//! Douyin URL parser suite (T 1.3 / FR-DL-01-A1, FR-PL-01-A1).
//!
//! Three layers, mirroring the parser:
//!
//! 1. `recognize` — the pure, zero-IO table: all six link shapes, plus
//!    文案夹链接、大小写、冗余参数、尾随标点 (and the ≤1s fast path, timed);
//! 2. `parse` through `PlatformAdapter` — targets plus the two new
//!    contract errors (short-link failure reasons, deferred targets with
//!    their M1 口径 distinction from plain unsupported links);
//! 3. short-link expansion over a local mock HTTP server
//!    (`douyin_short_link_share.json` fixture): the 302 chain, every
//!    failure mode, the redirect-loop threshold, and FR-DL-01-A1's ≤1s
//!    budget.
//!
//! Offline determinism, the two knobs: every test client maps the douyin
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

use lumicatch_lib::platform::douyin::{
    recognize, DouyinAdapter, RecognizedLink, UrlParser, PLATFORM,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, DeferredCategory, ListId, ListRequest, ListingVariant,
    ParsedTarget, PlatformAdapter, ShortLinkFailure, TargetKind, TargetKindFlags, TargetRef,
    WorkId,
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

/// A scripted local HTTP/1.1 server on 127.0.0.1 — the offline stand-in
/// for the v.douyin.com short-link resolver. Requests are read and
/// answers written over `std::net` streams, one thread per connection;
/// the harness process tears the threads down when the tests end.
///
/// (The AGENTS.md `localhost` rule is about browser tests behind system
/// proxies; this listener is addressed by exact `SocketAddr` through the
/// client's DNS override plus `no_proxy()`, so no proxy can intercept.)
struct MockServer {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
}

impl MockServer {
    /// Binds `127.0.0.1:0`, builds the route table with the bound port in
    /// hand (routes and links both carry it), then serves on a background
    /// thread.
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

/// Serves one connection: reads the request head (every request the
/// parser sends is a bodyless GET) and answers by (host, path).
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
    "v.douyin.com",
    "v.iesdouyin.com",
    "www.iesdouyin.com",
    "www.douyin.com",
];

/// A client that routes the douyin hosts onto the mock server and never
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
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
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
    /// A `single_work` target with this work id — both video and note
    /// (图集) URLs: the work-type distinction arrives with metadata
    /// (T 1.4), never from the URL.
    Work(&'static str),
    /// An `author_posts` target with this sec_uid (UL #2).
    Author(&'static str),
    /// A short link expanding to this normalized URL.
    Short(&'static str),
    /// A posts-semantics variant target (T 2.2): the 合集/音乐页 shape
    /// with its variant and id.
    Variant(ListingVariant, &'static str),
    /// A douyin link no shape covers; the echo is the normalized link.
    Unrecognized(&'static str),
    /// No douyin link in the input.
    NoLink,
}

/// The recognition table (T 1.3 测试策略: 表驱动): link samples → expected
/// kind/id, shared by the correctness walk and the fast-path timing walk.
fn recognition_table() -> Vec<(&'static str, Expected)> {
    const VIDEO_ID: &str = "7301929012345678901";
    const SEC_UID: &str = "MS4wLjABAAAA_synthetic-sec-uid-0123456789";
    const COLLECTION_ID: &str = "7123456789012345678";
    const MUSIC_ID: &str = "7299123456789012345";

    vec![
        // 1. 短链 — every short-host form, a scheme-less paste (normalized
        //    to https), and a ported host (offline-mock form).
        (
            "https://v.douyin.com/iR2ABCD/",
            Expected::Short("https://v.douyin.com/iR2ABCD/"),
        ),
        (
            "https://v.iesdouyin.com/iR2ABCD/",
            Expected::Short("https://v.iesdouyin.com/iR2ABCD/"),
        ),
        (
            "v.douyin.com/iR2ABCD/",
            Expected::Short("https://v.douyin.com/iR2ABCD/"),
        ),
        (
            "http://v.douyin.com:8080/iR2ABCD/",
            Expected::Short("http://v.douyin.com:8080/iR2ABCD/"),
        ),
        // 2. 视频 — path form, share form, no trailing slash, and the
        //    modal_id popup outranking its carrying user page.
        (
            "https://www.douyin.com/video/7301929012345678901",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/video/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.iesdouyin.com/share/video/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/user/MS4wLjABAAAA_synthetic-sec-uid-0123456789/?modal_id=7301929012345678901",
            Expected::Work(VIDEO_ID),
        ),
        // 3. 图集 — note, gallery and slides all carry the work id.
        (
            "https://www.douyin.com/note/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/gallery/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/slides/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        // 4. 用户主页 — the sec_uid (UL #2), share form included.
        (
            "https://www.douyin.com/user/MS4wLjABAAAA_synthetic-sec-uid-0123456789/",
            Expected::Author(SEC_UID),
        ),
        (
            "https://www.douyin.com/share/user/MS4wLjABAAAA_synthetic-sec-uid-0123456789/",
            Expected::Author(SEC_UID),
        ),
        // 5. 合集 — collection and mix, both the same posts-semantics
        //    variant (T 2.2): kind author_posts, keyed by the mix id.
        (
            "https://www.douyin.com/collection/7123456789012345678/",
            Expected::Variant(ListingVariant::Collection, COLLECTION_ID),
        ),
        (
            "https://www.douyin.com/mix/7123456789012345678/",
            Expected::Variant(ListingVariant::Collection, COLLECTION_ID),
        ),
        // 6. 音乐页 — the music variant (T 2.2).
        (
            "https://www.douyin.com/music/7299123456789012345/",
            Expected::Variant(ListingVariant::MusicPage, MUSIC_ID),
        ),
        // 文案夹链接 — share text around the link; the first douyin link wins.
        (
            "8.92 pQk:/ 05/28 【示例】看看 https://www.douyin.com/video/7301929012345678901/ 复制此链接打开抖音",
            Expected::Work(VIDEO_ID),
        ),
        (
            "看看 https://v.douyin.com/iR2ABCD/ 真不错",
            Expected::Short("https://v.douyin.com/iR2ABCD/"),
        ),
        // 大小写 — the url crate normalizes scheme and host; the path
        // keyword matches case-insensitively, the id keeps its spelling.
        (
            "HTTPS://WWW.DOUYIN.COM/Video/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://DouYin.Com/user/MS4wLjABAAAA_synthetic-sec-uid-0123456789/",
            Expected::Author(SEC_UID),
        ),
        (
            "HTTPS://V.DOUYIN.COM/iR2ABCD/",
            Expected::Short("https://v.douyin.com/iR2ABCD/"),
        ),
        // 冗余参数 — everything but modal_id is ignored.
        (
            "https://www.douyin.com/video/7301929012345678901/?from=share&utm_source=copy&utm_campaign=share_link&mode=user",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/user/MS4wLjABAAAA_synthetic-sec-uid-0123456789/?enter_from=share",
            Expected::Author(SEC_UID),
        ),
        // 尾随标点 — CJK punctuation, a trailing full stop, and an
        // unbalanced closing paren from a parenthesized paste.
        (
            "看看这个 https://www.douyin.com/video/7301929012345678901/，真不错。",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.douyin.com/video/7301929012345678901/.",
            Expected::Work(VIDEO_ID),
        ),
        (
            "(https://www.douyin.com/video/7301929012345678901/)",
            Expected::Work(VIDEO_ID),
        ),
        // Unsupported douyin shapes — live rooms, douyin's logged-in
        // `self` placeholder, long video, a 音乐页 id that is not a
        // number, bare hosts.
        (
            "https://live.douyin.com/1234567890",
            Expected::Unrecognized("https://live.douyin.com/1234567890"),
        ),
        // The music route's digit guard, the mirror of tiktok's
        // `/video/not-digits` row: the `/music/` keyword alone names no
        // page id, so a non-numeric segment falls through to the
        // unrecognized echo instead of becoming a listing target (the id
        // is handed to the platform endpoint as a numeric `music_id`).
        (
            "https://www.douyin.com/music/abc",
            Expected::Unrecognized("https://www.douyin.com/music/abc"),
        ),
        (
            "https://www.douyin.com/user/self",
            Expected::Unrecognized("https://www.douyin.com/user/self"),
        ),
        (
            "https://www.douyin.com/lvdetail/7331203341890049058",
            Expected::Unrecognized("https://www.douyin.com/lvdetail/7331203341890049058"),
        ),
        (
            "https://www.douyin.com/",
            Expected::Unrecognized("https://www.douyin.com/"),
        ),
        (
            "https://v.douyin.com/",
            Expected::Unrecognized("https://v.douyin.com/"),
        ),
        // Not douyin at all — skipped by the scan — and no link at all.
        (
            "https://example.com/video/7301929012345678901",
            Expected::NoLink,
        ),
        (
            "https://tiktok.com/@someone/video/1234567890123456789",
            Expected::NoLink,
        ),
        ("看看这个视频真不错", Expected::NoLink),
    ]
}

#[test]
fn recognition_table_covers_all_six_link_shapes() {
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
        (Expected::Author(sec_uid), RecognizedLink::Target(target)) => {
            assert_eq!(
                target,
                ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new(sec_uid),
                    },
                },
                "input: {input}"
            );
        }
        (Expected::Short(url), RecognizedLink::ShortLink { url: hit }) => {
            assert_eq!(hit, url, "input: {input}");
        }
        (Expected::Variant(variant, id), RecognizedLink::Target(target)) => {
            assert_eq!(
                target,
                ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Listing {
                        variant,
                        list_id: ListId::new(id),
                    },
                },
                "input: {input}"
            );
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
                "v.douyin.com/iR2ABCD".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.douyin.com:{port}/video/7301929012345678901/"
                )),
            ),
            (
                "www.douyin.com/video/7301929012345678901".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let adapter = DouyinAdapter::with_client(mock_client(server.addr));
    const SEC_UID: &str = "MS4wLjABAAAA_synthetic-sec-uid-0123456789";

    // (input, expected kind, expected reference). The short link speaks
    // plain http to the mock (the fixture README documents the
    // accommodation) — recognition is scheme-agnostic.
    let cases = [
        (
            format!("http://v.douyin.com:{}/iR2ABCD/", server.addr.port()),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            "https://www.douyin.com/video/7301929012345678901/".to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            "https://www.douyin.com/note/7301929012345678901/?from=share".to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            format!("https://www.douyin.com/user/{SEC_UID}/"),
            TargetKind::AuthorPosts,
            TargetRef::Author {
                author_id: AuthorId::new(SEC_UID),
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

    // The user-homepage target maps onto the listing request shape the
    // pipeline will page (Phase 2); the single-work one does not.
    let author = adapter
        .parse_url(&format!("https://www.douyin.com/user/{SEC_UID}/"))
        .await
        .expect("the user homepage parses");
    assert_eq!(
        author.as_list_request(),
        Some(ListRequest::author(
            TargetKind::AuthorPosts,
            AuthorId::new(SEC_UID)
        ))
    );
    let single = adapter
        .parse_url("https://www.douyin.com/video/7301929012345678901/")
        .await
        .expect("the work URL parses");
    assert_eq!(single.as_list_request(), None);
}

#[test]
fn adapter_claims_douyin_hosts_only() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = DouyinAdapter::with_client(mock_client(server.addr));

    // can_parse sees raw paste text — a douyin link inside share text
    // must route to this adapter through the registry.
    for input in [
        "https://www.douyin.com/video/7301929012345678901/",
        "https://v.douyin.com/iR2ABCD/",
        "v.douyin.com/iR2ABCD/",
        "看看 https://www.iesdouyin.com/share/note/7301929012345678901/ 好看",
    ] {
        assert!(adapter.can_parse(input), "claims {input}");
    }
    for input in [
        "https://tiktok.com/@someone/video/1234567890123456789",
        "https://example.com/x",
        "看看这个视频真不错",
    ] {
        assert!(!adapter.can_parse(input), "does not claim {input}");
    }
}

#[test]
fn m2_capability_declaration_covers_the_three_listing_calibers() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = DouyinAdapter::with_client(mock_client(server.addr));
    let caps = *adapter.capabilities();

    // T 2.2: the declaration widens from the M1 single-work link to the
    // three author listing kinds the J2 mode tabs offer (FR-DL-02/03/04
    // — posts, likes, collections). The 合集/音乐页 variants ride the
    // posts kind (no separate flag). T 3.4: the account kinds join the
    // declaration (FR-DL-05/06 — J3's own listings, login-required);
    // T 3.5: `following_selection` joins too (FR-DL-07 — the J7
    // selection's pull, login-required like the other account kinds).
    let offered = [
        TargetKind::SingleWork,
        TargetKind::AuthorPosts,
        TargetKind::AuthorLikes,
        TargetKind::AuthorCollections,
        TargetKind::MyLikes,
        TargetKind::MyCollections,
        TargetKind::FollowingSelection,
    ];
    for kind in TargetKind::ALL {
        assert_eq!(caps.supports(kind), offered.contains(&kind), "{kind}");
    }
    // The author listings never require a login (task-model §2: 否 —
    // 依赖对方公开); the account kinds DO (the own listings are the
    // login's data — the creation/execution gates key on this
    // declaration).
    assert!(!caps.requires_login(TargetKind::AuthorPosts));
    assert!(!caps.requires_login(TargetKind::AuthorLikes));
    assert!(!caps.requires_login(TargetKind::AuthorCollections));
    assert!(caps.requires_login(TargetKind::MyLikes));
    assert!(caps.requires_login(TargetKind::MyCollections));
    assert!(caps.requires_login(TargetKind::FollowingSelection));
    assert_eq!(
        caps.requires_login_for,
        TargetKindFlags::EMPTY
            .with(TargetKind::MyLikes)
            .with(TargetKind::MyCollections)
            .with(TargetKind::FollowingSelection)
    );
}

#[tokio::test]
async fn collection_and_music_links_parse_to_variant_targets() {
    // T 2.2 (the M1 deferral resolved): the 合集/音乐页 shapes parse
    // into supported posts-semantics targets — kind `author_posts` with
    // a Listing reference carrying the variant and the page id — so the
    // batch pipeline pages them through the same listing walk; the J1
    // single-work surfaces still refuse them with the batch-scope code.
    let server = MockServer::start(|_| Vec::new());
    let adapter = DouyinAdapter::with_client(mock_client(server.addr));

    // (input, expected variant, expected id)
    let table = [
        (
            "https://www.douyin.com/collection/7123456789012345678/",
            ListingVariant::Collection,
            "7123456789012345678",
        ),
        (
            "https://www.douyin.com/mix/7123456789012345678/",
            ListingVariant::Collection,
            "7123456789012345678",
        ),
        (
            "https://www.douyin.com/music/7299123456789012345/",
            ListingVariant::MusicPage,
            "7299123456789012345",
        ),
    ];
    for (input, variant, target_id) in table {
        let target = adapter
            .parse_url(input)
            .await
            .unwrap_or_else(|err| panic!("variant links parse to targets: {err} ({input})"));
        assert_eq!(target.platform, PLATFORM, "input: {input}");
        assert_eq!(target.kind, TargetKind::AuthorPosts, "input: {input}");
        assert_eq!(
            target.reference,
            TargetRef::Listing {
                variant,
                list_id: ListId::new(target_id),
            },
            "input: {input}"
        );
        // The variant target maps onto the listing request the batch
        // pipeline pages (module doc: adapter routing data).
        assert_eq!(
            target.as_list_request(),
            Some(ListRequest::variant(
                TargetKind::AuthorPosts,
                variant,
                ListId::new(target_id)
            )),
            "input: {input}"
        );
    }
}

#[tokio::test]
async fn unsupported_input_carries_the_extracted_link_or_the_raw_text() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = DouyinAdapter::with_client(mock_client(server.addr));

    // A douyin link no shape covers echoes the extracted link (J1-E1's
    // inline hint names it, not the whole paste).
    let err = adapter
        .parse_url("看看 https://live.douyin.com/1234567890 直播间")
        .await
        .expect_err("a live link is no supported target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(url, "https://live.douyin.com/1234567890");

    // Text with no douyin link at all echoes the raw input.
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
        serde_json::from_str(include_str!("fixtures/douyin_short_link_share.json"))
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
                "v.douyin.com/answers-200".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "v.douyin.com/answers-404".to_owned(),
                MockRoute::Status(404, "Not Found"),
            ),
            (
                "v.douyin.com/no-location".to_owned(),
                MockRoute::Status(302, "Found"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    // 非 302 — a 200 or a 404 first answer is a dead or non-share link.
    for code in ["answers-200", "answers-404"] {
        let short_link = format!("http://v.douyin.com:{}/{code}/", server.addr.port());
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
    let short_link = format!("http://v.douyin.com:{}/no-location/", server.addr.port());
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
                "v.douyin.com/loop-a".to_owned(),
                MockRoute::Redirect(format!("http://v.douyin.com:{port}/loop-b/")),
            ),
            (
                "v.douyin.com/loop-b".to_owned(),
                MockRoute::Redirect(format!("http://v.douyin.com:{port}/loop-a/")),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    let err = parser
        .parse(&format!(
            "http://v.douyin.com:{}/loop-a/",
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
    // The threshold pinned behaviorally: 5 redirects are followed, the
    // 6th redirect is refused — 6 requests in total (MAX_SHORT_LINK_HOPS
    // + 1). If the threshold changes, this count changes with it.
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

    let short_link = format!("https://v.douyin.com:{}/iR2ABCD/", dead.port());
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
                "v.douyin.com/off-platform".to_owned(),
                MockRoute::Redirect(format!("http://example.com:{port}/landing")),
            ),
            (
                "example.com/landing".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "v.douyin.com/off-shape".to_owned(),
                MockRoute::Redirect(format!("http://www.douyin.com:{port}/garbage/path/")),
            ),
            (
                "www.douyin.com/garbage/path".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client_for(server.addr, &["example.com"]));

    // A share link whose landing page is off-platform.
    let err = parser
        .parse(&format!(
            "http://v.douyin.com:{}/off-platform/",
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
            "http://v.douyin.com:{}/off-shape/",
            server.addr.port()
        ))
        .await
        .expect_err("an unshaped landing is no target");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        format!("http://www.douyin.com:{}/garbage/path/", server.addr.port())
    );
}

// ---------------------------------------------------------------------------
// Registry and contract shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_routes_wrapped_share_text_to_the_douyin_adapter() {
    let server = MockServer::start(|port| {
        vec![
            (
                "v.douyin.com/iR2ABCD".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.douyin.com:{port}/video/7301929012345678901/"
                )),
            ),
            (
                "www.douyin.com/video/7301929012345678901".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(DouyinAdapter::with_client(mock_client(
        server.addr,
    ))));

    // The smart-bar entry: raw paste text routes through can_parse to the
    // douyin adapter, the wrapped short link expands, the target returns.
    let target = registry
        .parse_url(&format!(
            "复制此链接打开抖音 http://v.douyin.com:{}/iR2ABCD/ 看看",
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

#[test]
fn new_contract_errors_carry_stable_codes_and_retryability() {
    // The parse-side additions (T 1.3) extend the i18n code table:
    // errors.short_link_unresolved and errors.deferred_target, one code
    // per variant, distinct from errors.unsupported_link.
    let err = AdapterError::ShortLinkUnresolved {
        platform: PLATFORM,
        url: "https://v.douyin.com/dead/".to_owned(),
        reason: ShortLinkFailure::RedirectLoop,
    };
    assert_eq!(err.code(), "short_link_unresolved");
    assert!(!err.is_retryable());

    let err = AdapterError::DeferredTarget {
        platform: PLATFORM,
        url: "https://www.douyin.com/collection/7123456789012345678/".to_owned(),
        category: DeferredCategory::Collection,
        target_id: "7123456789012345678".to_owned(),
    };
    assert_eq!(err.code(), "deferred_target");
    assert!(!err.is_retryable());
    // The M1 口径 distinction, pinned on the actual codes: a deferred link
    // and an unrecognized link never share an i18n key.
    let unsupported = AdapterError::UnsupportedLink {
        url: "https://live.douyin.com/1234567890".to_owned(),
    };
    assert_eq!(unsupported.code(), "unsupported_link");
    assert_ne!(err.code(), unsupported.code());
}
