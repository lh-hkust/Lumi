//! Douyin page-bridge routing seam suite (T U.18b; design
//! `phases/page-bridge-design.md` §4.3/§5.2) — the degrade matrix driven
//! by a **mock bridge** (a scripted-answer `PageBridge` port), all
//! offline: zero WebView, zero hidden window. The direct chain's offline
//! stand-in is the same local mock TLS HTTP server the T 1.4 suite uses
//! (`tests/douyin_work_meta.rs`'s recipe: the douyin/App hosts resolved
//! onto `127.0.0.1` through reqwest's DNS override, `no_proxy()`, the
//! real sign engine signing the real query bytes).
//!
//! The double-state discipline (U18B-A3): the two adapters over the
//! same server — the default (NoBridge) and the mock-bridge-injected —
//! prove the seam's two lanes. The default adapter walks the **current
//! signed direct chain** (the server records the a_bogus/msToken-signed
//! request — the pre-seam behavior, byte-shape for byte-shape); the
//! injected adapter routes D1 requests through the **port** (the bridge
//! records the SDK-stripped request, the server records nothing), and
//! the two lanes answer the **same fixture body**, so the collected
//! `WorkMeta` compares equal — the routing only swaps the transport
//! face (P17).
//!
//! The matrix rows this suite pins (§3's degrade matrix + the answer
//! families):
//!
//! | Row | Expected |
//! |---|---|
//! | D1 (whitelisted + owner + logged-in + live window) | through the port: stripped request recorded, server untouched, same `WorkMeta` as the direct lane |
//! | D1 on a whitelisted **listing** lane (`aweme/post/`) | through the port |
//! | D2 / D1-login-clause / D5 (facts flipped) | the current signed direct chain (server answers, port never fetched) |
//! | D3 (no session) | the direct chain |
//! | D4 (a PLAIN endpoint, `user/following/list/`) | the direct chain, even with every fact true |
//! | D7 (the ladder exhausted) | the whole request degrades to the direct chain |
//! | Argus 403 from the port | terminal `SignFailure`, no App fallback (`换通道也无用`) |
//! | login-required body from the port | `LoginExpired` — the shared single-source classifier |

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lumicatch_lib::account::bridge_window::{
    BridgeJob, BridgePageHost, BridgeProfileBook, BridgeWindowClient, FetchBudgets, SettledJob,
    TakeDoneReport,
};
use lumicatch_lib::platform::douyin::bridge::{
    BridgeAnswer, BridgeError, BridgeRequest, BridgeRouteFacts, NoBridge, PageBridge,
};
use lumicatch_lib::platform::douyin::{DouyinAdapter, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, AuthorId, ListRequest, PageCursor, PlatformAdapter, TargetKind,
    WorkId, WorkMeta,
};
use url::form_urlencoded;

// ---------------------------------------------------------------------------
// Fixtures (the T 1.4 suite's own — the same bodies both lanes answer)
// ---------------------------------------------------------------------------

const DETAIL_VIDEO_CLEAN: &str = include_str!("fixtures/douyin/detail_video_clean.json");
const DETAIL_LOGIN_REQUIRED: &str = include_str!("fixtures/douyin/detail_login_required.json");

/// The scripted bridge's clean listing body (an inline counterpart of the
/// detail fixtures — one collectable entry).
const POST_LISTING: &str = r#"{"status_code":0,"has_more":false,"max_cursor":1,"aweme_list":[{"aweme_id":"7350549646003625473","desc":"桥接列表示例","create_time":1730200000,"author":{"sec_uid":"MS4wLjABAAAASyntheticSecUid00000001","nickname":"拾光示例作者"}}]}"#;

/// The scripted bridge's following body (the D4 row's direct-lane answer).
const FOLLOWING_PAGE: &str = r#"{"status_code":0,"has_more":false,"follow_list":[{"sec_uid":"MS4wLjABAAAASyntheticSecUid00000001","nickname":"拾光示例作者","signature":"示例签名"}]}"#;

// The mock backend serves TLS (the adapter's endpoints are https
// constants): a self-signed certificate for the mocked hosts — the T 1.4
// suite's own committed fixture pair, synthetic and worthless outside
// these suites.
const MOCK_TLS_CERT: &str = include_str!("fixtures/douyin/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/douyin/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/douyin/tls/mock_cert_key.pem");

// ---------------------------------------------------------------------------
// The mock douyin backend (the T 1.4 suite's harness, trimmed to this
// suite's rule shapes)
// ---------------------------------------------------------------------------

/// A valid-shaped (164-char) session msToken — rides the direct query
/// verbatim, so the D1 strip assertion (the port's request carries none)
/// is meaningful.
const STALE_MS_TOKEN: &str = "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";

/// The endpoints the adapter contacts.
const WEB_DETAIL_HOST: &str = "www.douyin.com";
const WEB_DETAIL_PATH: &str = "/aweme/v1/web/aweme/detail/";
const POST_LISTING_HOST: &str = "www.douyin.com";
const POST_LISTING_PATH: &str = "/aweme/v1/web/aweme/post/";
const FOLLOWING_PATH: &str = "/aweme/v1/web/user/following/list/";
const APP_REGISTER_HOST: &str = "log.snssdk.com";
const APP_DETAIL_HOST: &str = "api.amemv.com";

/// The matrix's every-clause-true facts (the port's profile-side half).
fn all_true_facts() -> BridgeRouteFacts {
    BridgeRouteFacts {
        account_is_profile_owner: true,
        profile_logged_in: true,
        bridge_available: true,
    }
}

/// One recorded HTTP request.
#[derive(Clone)]
struct Recorded {
    host: String,
    path: String,
    query: String,
}

impl Recorded {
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
}

/// One routing rule: (host, path), first match wins.
struct Rule {
    host: &'static str,
    path: &'static str,
    response: MockResponse,
}

impl Rule {
    fn json(host: &'static str, path: &'static str, body: &'static str) -> Self {
        Self {
            host,
            path,
            response: MockResponse::Json { status: 200, body },
        }
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the offline
/// stand-in for the direct chain's endpoints, recording every request it
/// serves (the T 1.4 suite's harness; addressed by exact `SocketAddr`
/// through the client's DNS override plus `no_proxy()`, so no proxy can
/// intercept).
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

    /// The requests served for one host, in arrival order.
    fn requests_for(&self, host: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.host == host)
            .collect()
    }

    fn requests(&self) -> Vec<Recorded> {
        let snapshot = self.requests.lock().expect("request log");
        snapshot.clone()
    }
}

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

/// Serves one TLS connection: reads the head and body, records the
/// request, answers by the first matching rule.
fn serve(
    stream: std::net::TcpStream,
    rules: &[Rule],
    log: &Mutex<Vec<Recorded>>,
    tls: &Arc<rustls::ServerConfig>,
) {
    use std::time::Duration;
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
    let _body = buffer
        .get(head_end + 4..)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default();
    log.lock().expect("request log").push(Recorded {
        host: host.clone(),
        path: path.to_owned(),
        query: query.to_owned(),
    });

    let matched = rules
        .iter()
        .find(|rule| rule.host == host && rule.path == path);
    let response = match matched.map(|rule| &rule.response) {
        Some(MockResponse::Json { status, body }) => format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        None => {
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        }
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// The hosts every test client maps onto the mock server.
const MOCK_HOSTS: [&str; 3] = [WEB_DETAIL_HOST, APP_REGISTER_HOST, APP_DETAIL_HOST];

/// A client that routes the douyin hosts onto the mock server, trusts
/// the mock's self-signed certificate, and never consults a system
/// proxy. Redirects stay off (the App chain relies on that).
fn mock_client(addr: SocketAddr) -> reqwest::Client {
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

// ---------------------------------------------------------------------------
// The scripted bridge (design §5.2's mock port)
// ---------------------------------------------------------------------------

/// One scripted step: the port's next answer (an answer or an error).
type Step = Result<BridgeAnswer, BridgeError>;

/// The scripted-answer mock bridge (design §5.2 — the
/// `CookieSource`-pattern mock port): canned routing facts, a canned
/// answer script replayed in order (the last step repeats when the
/// script runs dry; an empty script refuses like a gone window), and
/// every fetch recorded.
struct ScriptedBridge {
    facts: BridgeRouteFacts,
    script: Mutex<Vec<Step>>,
    fetched: Mutex<Vec<BridgeRequest>>,
}

impl ScriptedBridge {
    fn new(facts: BridgeRouteFacts, script: Vec<Step>) -> Self {
        Self {
            facts,
            script: Mutex::new(script),
            fetched: Mutex::new(Vec::new()),
        }
    }

    /// The fetch log, in arrival order.
    fn fetched(&self) -> Vec<BridgeRequest> {
        self.fetched.lock().expect("fetch log").clone()
    }
}

#[async_trait]
impl PageBridge for ScriptedBridge {
    fn route_facts(&self, _session: Option<&AdapterSession>) -> BridgeRouteFacts {
        self.facts
    }

    async fn fetch(&self, request: BridgeRequest) -> Result<BridgeAnswer, BridgeError> {
        self.fetched.lock().expect("fetch log").push(request);
        let mut script = self.script.lock().expect("script");
        match script.len() {
            0 => Err(BridgeError::RendererGone),
            1 => script[0].clone(),
            _ => script.remove(0),
        }
    }
}

/// One scripted answer step.
fn answered(status: u16, body: &str) -> Step {
    Ok(BridgeAnswer {
        status,
        body: body.to_owned(),
    })
}

// ---------------------------------------------------------------------------
// Drivers
// ---------------------------------------------------------------------------

/// The session every routing test rides (a uifid so the unsigned query
/// carries the SDK-managed names the D1 strip assertion keys on).
fn logged_in_session() -> AdapterSession {
    AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=a; ttwid=t; UIFID_TEMP=u1"
    ))
}

/// The rule table serving the clean detail fixture on the web chain
/// (the direct lane's answer — and the never-touched control for the
/// bridged lanes).
fn web_serves_clean_detail() -> Vec<Rule> {
    vec![Rule::json(
        WEB_DETAIL_HOST,
        WEB_DETAIL_PATH,
        DETAIL_VIDEO_CLEAN,
    )]
}

/// Fetches one work through a bridge-injected adapter.
async fn fetch_with_bridge(
    client: reqwest::Client,
    bridge: Option<Arc<dyn PageBridge>>,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    let mut adapter = DouyinAdapter::with_client(client);
    if let Some(bridge) = bridge {
        adapter = adapter.with_bridge(Some(bridge));
    }
    adapter
        .fetch_work_meta(&WorkId::new(work_id), session)
        .await
}

// ---------------------------------------------------------------------------
// U18B-A3: the default walks the current signed chain
// ---------------------------------------------------------------------------

/// U18B-A1/A3: the default adapter (no bridge injected) walks the
/// **current signed direct chain** — the server's recorded request
/// carries the real sign engine's `a_bogus`, the session's msToken and
/// the uifid parameter (the pre-seam request shape), and nothing but
/// the web host is contacted.
#[tokio::test]
async fn the_default_adapter_walks_the_current_signed_chain() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();

    let meta = fetch_with_bridge(
        mock_client(server.addr),
        None,
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the clean fixture collects over the direct chain");

    assert_eq!(meta.platform, PLATFORM);
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");

    let web = server.requests_for(WEB_DETAIL_HOST);
    assert_eq!(web.len(), 1, "exactly one direct web request");
    assert_eq!(web[0].path, WEB_DETAIL_PATH);
    let query = web[0].query_pairs();
    let a_bogus = query.get("a_bogus").expect("a_bogus param");
    assert!(!a_bogus.is_empty(), "the real sign engine must have run");
    assert_eq!(
        query.get("msToken").map(String::as_str),
        Some(STALE_MS_TOKEN)
    );
    assert_eq!(query.get("uifid").map(String::as_str), Some("u1"));
    assert_eq!(
        query.get("aweme_id").map(String::as_str),
        Some("7350000000000000001")
    );
    // The direct chain never touches the App hosts on a clean answer.
    assert!(server.requests_for(APP_REGISTER_HOST).is_empty());
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
}

/// U18B-A3: an **explicitly injected** NoBridge behaves exactly like no
/// injection — the same request shape on the wire, the same collected
/// work (the double-state control against the default adapter).
#[tokio::test]
async fn an_explicitly_injected_no_bridge_behaves_exactly_like_no_injection() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let client = mock_client(server.addr);

    let default = fetch_with_bridge(client.clone(), None, "7350000000000000001", Some(&session))
        .await
        .expect("the default collects");
    let explicit = fetch_with_bridge(
        client,
        Some(Arc::new(NoBridge)),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the explicit NoBridge collects");

    assert_eq!(default, explicit, "NoBridge ≡ no injection");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 2);
}

// ---------------------------------------------------------------------------
// U18B-A2: the D1 row routes through the port — both lane families
// ---------------------------------------------------------------------------

/// U18B-A2 (D1, the full chain): a whitelisted GATED detail request
/// with every fact true routes through the port — the stripped,
/// validated `BridgeRequest` (no msToken/uifid; the survivors verbatim),
/// the ladder delivering the body, the existing classification
/// normalizing it — and the direct chain is never touched. The
/// double-state half: the same request over the default adapter answers
/// the **same fixture body** through the direct chain, and the two
/// collected works compare equal (P17 — the routing only swaps the
/// transport face).
#[tokio::test]
async fn a_d1_request_routes_through_the_port_and_answers_the_same_as_the_direct_chain() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(200, DETAIL_VIDEO_CLEAN)],
    ));

    // The bridged lane: the port answers, the wire never sees it.
    let bridged = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the bridged lane collects");
    assert!(
        server.requests_for(WEB_DETAIL_HOST).is_empty(),
        "a D1 request never touches the direct chain"
    );

    let fetched = bridge.fetched();
    assert_eq!(fetched.len(), 1, "exactly one port fetch");
    let request = &fetched[0];
    assert_eq!(request.path, "/aweme/v1/web/aweme/detail/");
    assert_eq!(
        request.method,
        lumicatch_lib::platform::douyin::bridge::BridgeMethod::Get
    );
    assert!(request.form.is_empty());
    // P6: the SDK-managed names are stripped — the survivors verbatim.
    assert_eq!(
        request.query.get("msToken"),
        None,
        "msToken must be stripped"
    );
    assert_eq!(request.query.get("uifid"), None, "uifid must be stripped");
    assert_eq!(
        request.query.get("a_bogus"),
        None,
        "the unsigned face never carried one"
    );
    assert_eq!(request.query.get("aweme_id"), Some("7350000000000000001"));
    assert_eq!(request.query.get("aid"), Some("6383"));
    assert_eq!(request.query.get("device_platform"), Some("webapp"));

    // The double-state half: the default adapter answers the same body
    // over the direct chain — the same collected work.
    let direct = fetch_with_bridge(
        mock_client(server.addr),
        None,
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the direct lane collects");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert_eq!(
        bridged, direct,
        "the two lanes answer the same body — the routing only swaps the transport"
    );
}

/// U18B-A2 (D1, the listing lane): a whitelisted GATED **listing**
/// request (`aweme/post/`) routes through the port the same way — the
/// seam's listing builder feeds the port, the page normalizes from the
/// delivered body.
#[tokio::test]
async fn the_bridged_listing_pages_through_the_port() {
    let server = MockServer::start(vec![Rule::json(
        POST_LISTING_HOST,
        POST_LISTING_PATH,
        POST_LISTING,
    )]);
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(200, POST_LISTING)],
    ));

    let request = ListRequest {
        kind: TargetKind::AuthorPosts,
        author_id: Some(AuthorId::new("MS4wLjABAAAASyntheticSecUid00000001")),
        variant: None,
    };
    let batch = DouyinAdapter::with_client(mock_client(server.addr))
        .with_bridge(Some(bridge.clone()))
        .list_page(&request, None, Some(&session))
        .await
        .expect("the bridged listing pages");

    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].work_id.as_str(), "7350549646003625473");
    assert!(
        server.requests_for(POST_LISTING_HOST).is_empty(),
        "the D1 listing never touches the direct chain"
    );

    let fetched = bridge.fetched();
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].path, "/aweme/v1/web/aweme/post/");
    assert_eq!(
        fetched[0].query.get("sec_user_id"),
        Some("MS4wLjABAAAASyntheticSecUid00000001")
    );
    assert_eq!(
        fetched[0].query.get("msToken"),
        None,
        "the strip applies to every lane"
    );
    assert_eq!(batch.next_cursor, None, "has_more=false closes the walk");
}

// ---------------------------------------------------------------------------
// U18B-A2: every degrade verdict walks the current chain
// ---------------------------------------------------------------------------

/// U18B-A2 (the pre-flight matrix rows): each flipped fact — D2's owner
/// mismatch, D1's logged-out profile clause, D5's dead window — and the
/// anonymous shape (D3) walk the **current signed direct chain**: the
/// server answers (the request shape signed as ever), the port is never
/// fetched.
#[tokio::test]
async fn degrade_verdicts_walk_the_current_signed_chain() {
    let matrix: &[(&str, BridgeRouteFacts)] = &[
        (
            "D2: the account is not the profile owner",
            BridgeRouteFacts {
                account_is_profile_owner: false,
                ..all_true_facts()
            },
        ),
        (
            "D1's login clause: the profile is logged out",
            BridgeRouteFacts {
                profile_logged_in: false,
                ..all_true_facts()
            },
        ),
        (
            "D5: the bridge window is not usable",
            BridgeRouteFacts {
                bridge_available: false,
                ..all_true_facts()
            },
        ),
    ];
    for (label, facts) in matrix {
        let server = MockServer::start(web_serves_clean_detail());
        let session = logged_in_session();
        let bridge = Arc::new(ScriptedBridge::new(
            *facts,
            vec![answered(200, DETAIL_VIDEO_CLEAN)],
        ));

        let meta = fetch_with_bridge(
            mock_client(server.addr),
            Some(bridge.clone()),
            "7350000000000000001",
            Some(&session),
        )
        .await
        .unwrap_or_else(|error| panic!("row {label} must collect over the direct chain: {error}"));

        assert_eq!(meta.work_id.as_str(), "7350000000000000001", "row {label}");
        assert_eq!(
            server.requests_for(WEB_DETAIL_HOST).len(),
            1,
            "row {label} walks the direct chain"
        );
        assert!(
            bridge.fetched().is_empty(),
            "row {label} never fetches through the port"
        );
    }

    // D3: the anonymous shape — every fact true, no session to ride.
    let server = MockServer::start(web_serves_clean_detail());
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(200, DETAIL_VIDEO_CLEAN)],
    ));
    fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        None,
    )
    .await
    .expect("the anonymous shape collects over the direct chain");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert!(
        bridge.fetched().is_empty(),
        "an anonymous request never bridges"
    );
}

/// U18B-A2 (D4): a PLAIN-family endpoint — the following listing —
/// stays on the direct chain even with every fact true: the whitelist
/// is the router's hard boundary (P4/P13). T 4.0: the following walk
/// rides the `douyin-api` crate client — the app's routing verdict
/// (the crate lane consults the same matrix before configuring the
/// client) keeps the port out of a PLAIN lane's way, and the crate's
/// direct signed channel answers against the plain-HTTP mock its
/// base-URL hook points at.
#[tokio::test]
async fn non_whitelisted_paths_stay_on_the_direct_chain() {
    // T 4.0: the following walk rides the `douyin-api` crate client,
    // which builds its own transport — the TLS-resolved `mock_client`
    // cannot reach it, so the crate lane's base-URL hook (the
    // `with_api_hooks` seam) points it at a plain-HTTP loopback mock.
    let (base, hits) = plain_json_server(FOLLOWING_PATH, FOLLOWING_PAGE);
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(200, FOLLOWING_PAGE)],
    ));

    // A cursor-carried sec_uid skips the own-identity resolution — the
    // walk goes straight to the following endpoint.
    let client = {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client")
    };
    let hooks = lumicatch_lib::platform::douyin::ApiClientHooks {
        base_url: Some(base),
        retry_delays: Some((
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
            std::time::Duration::from_millis(1),
        )),
    };
    let batch = DouyinAdapter::with_client(client)
        .with_api_hooks(hooks)
        .with_bridge(Some(bridge.clone()))
        .list_following(
            Some(PageCursor::new("sec:MS4wLjABAAAASyntheticSecUid00000001:0")),
            Some(&session),
        )
        .await
        .expect("the following listing collects over the direct chain");

    assert_eq!(batch.authors.len(), 1);
    assert_eq!(
        batch.authors[0].profile.author_id.as_str(),
        "MS4wLjABAAAASyntheticSecUid00000001"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the direct lane answered");
    assert!(
        bridge.fetched().is_empty(),
        "a PLAIN endpoint never bridges, whatever the facts"
    );
}

/// A plain-HTTP one-route mock (T 4.0's crate lane): binds an ephemeral
/// loopback port, answers every request to `path` with `body`, counts
/// the hits, and closes each connection (one request per connection,
/// the same discipline the crate's own offline mocks use). The crate
/// client builds its own transport, so this is the lane its base-URL
/// hook points at — the TLS-resolved `mock_client` cannot reach it.
fn plain_json_server(path: &'static str, body: &'static str) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("the plain mock binds an ephemeral port");
    let port = listener
        .local_addr()
        .expect("the plain mock reports its port");
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buffer = [0u8; 8192];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let target = head
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            if target.split('?').next() == Some(path) {
                counter.fetch_add(1, Ordering::SeqCst);
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(answer.as_bytes());
                let _ = stream.flush();
            } else {
                let answer =
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = stream.write_all(answer.as_bytes());
                let _ = stream.flush();
            }
        }
    });
    (format!("http://127.0.0.1:{}", port.port()), hits)
}

// ---------------------------------------------------------------------------
// U18B-A4: the answer families through the port, at the seam
// ---------------------------------------------------------------------------

/// U18B-A4 (the Argus terminal): a 403 answer from the port surfaces a
/// **terminal** `SignFailure` — the direct chain is never walked (no
/// App fallback either: the page signature is the strongest signing,
/// changing channels cannot improve the answer, D1).
#[tokio::test]
async fn an_argus_rejection_from_the_bridge_surfaces_a_terminal_sign_failure() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(403, "")],
    ));

    let error = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect_err("an Argus rejection must surface");

    assert!(
        matches!(error, AdapterError::SignFailure { platform, .. } if platform == PLATFORM),
        "got {error:?}"
    );
    assert!(
        server.requests().is_empty(),
        "a bridge-Argus answer changes no channel — the direct chain and the App chain are never walked"
    );
    assert_eq!(bridge.fetched().len(), 1, "one fetch, zero retries (P11)");
}

/// U18B-A4 (the exhausted ladder, D7): a bridge that keeps answering
/// transients exhausts the 1/2/5s ×3 tier and the **whole request
/// degrades to the direct chain** — the server answers the clean
/// fixture, the collected work lands.
#[tokio::test(start_paused = true)]
async fn an_exhausted_ladder_degrades_the_whole_request_to_the_direct_chain() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![
            answered(500, ""),
            answered(200, ""),
            answered(503, ""),
            answered(500, ""),
        ],
    ));

    let meta = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the degraded request collects over the direct chain");

    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(bridge.fetched().len(), 4, "three tiers, then exhaustion");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
}

/// U18B-A2/P10 (the response single source): a login-required body
/// delivered by the bridge surfaces `LoginExpired` through the shared
/// classifier — the same exit the direct chain's 2483 rule reads
/// (ERR-04), and the direct chain is never walked for it.
#[tokio::test]
async fn a_login_required_bridge_body_surfaces_login_expired() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let bridge = Arc::new(ScriptedBridge::new(
        all_true_facts(),
        vec![answered(200, DETAIL_LOGIN_REQUIRED)],
    ));

    let error = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect_err("a login-required body must surface");

    assert!(
        matches!(error, AdapterError::LoginExpired { platform } if platform == PLATFORM),
        "got {error:?}"
    );
    assert!(
        server.requests().is_empty(),
        "the login answer changes no channel"
    );
    assert_eq!(bridge.fetched().len(), 1, "no retry past a login answer");
}

// ---------------------------------------------------------------------------
// U19-A4: the mock-lane client — the real port implementation over a
// scripted window host
// ---------------------------------------------------------------------------

/// One scripted collect step for the window host.
type HostStep = Result<TakeDoneReport, BridgeError>;

/// The scripted window host (U19-A3's trait-ized window handle): the real
/// `BridgeWindowClient` lane minus the WebView — `ensure_ready` scripts
/// open outcomes, the collect poll answers the script (the last step
/// repeats; an empty script refuses like a gone window), and every host
/// call is recorded. The real hidden window's own eval surface is the
/// dev run's walk (U19-H1); everything above the host is the code under
/// test here.
struct ScriptedHost {
    ready: Mutex<Result<(), BridgeError>>,
    steps: Mutex<Vec<HostStep>>,
    ensured: AtomicUsize,
    dispatched: Mutex<Vec<BridgeJob>>,
}

impl ScriptedHost {
    fn ready() -> Self {
        Self {
            ready: Mutex::new(Ok(())),
            steps: Mutex::new(Vec::new()),
            ensured: AtomicUsize::new(0),
            dispatched: Mutex::new(Vec::new()),
        }
    }

    fn failing(error: BridgeError) -> Self {
        Self {
            ready: Mutex::new(Err(error)),
            ..Self::ready()
        }
    }

    fn scripted(steps: Vec<HostStep>) -> Self {
        Self {
            steps: Mutex::new(steps),
            ..Self::ready()
        }
    }

    fn ensured(&self) -> usize {
        self.ensured.load(Ordering::SeqCst)
    }

    fn dispatched(&self) -> Vec<BridgeJob> {
        self.dispatched.lock().expect("dispatch log").clone()
    }
}

#[async_trait]
impl BridgePageHost for ScriptedHost {
    async fn ensure_ready(&self) -> Result<(), BridgeError> {
        self.ensured.fetch_add(1, Ordering::SeqCst);
        *self.ready.lock().expect("ready script")
    }

    async fn dispatch(&self, job: &BridgeJob) -> Result<(), BridgeError> {
        self.dispatched
            .lock()
            .expect("dispatch log")
            .push(job.clone());
        Ok(())
    }

    async fn collect(&self) -> Result<TakeDoneReport, BridgeError> {
        let mut steps = self.steps.lock().expect("collect script");
        match steps.len() {
            0 => Err(BridgeError::RendererGone),
            1 => steps[0].clone(),
            _ => steps.remove(0),
        }
    }
}

/// One settled-entry report step.
fn settled_report(id: u64, status: u16, body: &'static str) -> HostStep {
    Ok(TakeDoneReport {
        done: vec![SettledJob {
            id,
            state: "done".to_owned(),
            status: Some(status),
            body: Some(body.to_owned()),
            error: None,
        }],
        running: 0,
    })
}

/// The book whose owner is the session every routing test rides
/// (`sessionid=a` — `logged_in_session`'s own marker): the landed login
/// recorded the owner, exactly the way login.rs's single record point
/// does.
fn owner_book() -> Arc<BridgeProfileBook> {
    let book = Arc::new(BridgeProfileBook::default());
    book.record_landed_login("acc-owner", Some("a"));
    book
}

/// The real client over a scripted host (the mock-lane handle): the same
/// `BridgeWindowClient` the mock lane injects, with shrunk budgets.
fn mock_lane_client(host: Arc<ScriptedHost>, book: Arc<BridgeProfileBook>) -> Arc<dyn PageBridge> {
    let host: Arc<dyn BridgePageHost> = host;
    // Shrunk poll cadence, but a real-clock-safe fetch budget (this suite
    // runs unpaused; a 5ms total budget is a scheduling hiccup away from a
    // spurious Timeout-degrade).
    Arc::new(
        BridgeWindowClient::new(host, book).with_budgets(FetchBudgets {
            poll: Duration::from_millis(1),
            fetch: Duration::from_secs(5),
        }),
    )
}

/// U19-A4 (D1 through the real client): a whitelisted GATED detail request
/// whose session belongs to the profile owner routes through the **real**
/// client lane — the facts derived from the book (not scripted), the
/// protocol validations, the lazy open, the dispatched §4.4 job (the
/// douyin-origin URL, the SDK-managed params stripped), the settled
/// answer delivered and normalized by the existing chain — and the
/// direct chain is never touched. The double-state half: the same request
/// over the default adapter answers the **same** body through the direct
/// chain, and the two collected works compare equal (P17).
#[tokio::test]
async fn a_d1_request_routes_through_the_mock_lane_client() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let host = Arc::new(ScriptedHost::scripted(vec![
        Ok(TakeDoneReport {
            done: vec![],
            running: 1,
        }),
        settled_report(0, 200, DETAIL_VIDEO_CLEAN),
    ]));
    let bridge = mock_lane_client(Arc::clone(&host), owner_book());

    let bridged = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the mock-lane client collects");
    assert!(
        server.requests_for(WEB_DETAIL_HOST).is_empty(),
        "a D1 request never touches the direct chain"
    );

    // The dispatched §4.4 job: the douyin-origin forwarded URL with the
    // SDK-managed names stripped, the client's id sequence, GET.
    let dispatched = host.dispatched();
    assert_eq!(dispatched.len(), 1, "exactly one dispatch");
    let job = &dispatched[0];
    assert_eq!(job.id, 0);
    assert_eq!(
        job.method,
        lumicatch_lib::platform::douyin::bridge::BridgeMethod::Get
    );
    assert_eq!(job.form, None);
    let (origin_and_path, query) = job
        .url
        .split_once('?')
        .expect("the forwarded URL carries the query");
    assert_eq!(
        origin_and_path, "https://www.douyin.com/aweme/v1/web/aweme/detail/",
        "§4.4's forwarding rule"
    );
    let pairs: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        pairs.get("aweme_id").map(String::as_str),
        Some("7350000000000000001")
    );
    assert_eq!(pairs.get("aid").map(String::as_str), Some("6383"));
    assert_eq!(
        pairs.get("device_platform").map(String::as_str),
        Some("webapp")
    );
    assert!(!pairs.contains_key("msToken"), "msToken must be stripped");
    assert!(!pairs.contains_key("uifid"), "uifid must be stripped");
    assert!(
        !pairs.contains_key("a_bogus"),
        "a_bogus must never ride the bridge job"
    );
    assert_eq!(host.ensured(), 1, "the lazy open ran once");

    // The double-state half: the same body over the direct chain.
    let direct = fetch_with_bridge(
        mock_client(server.addr),
        None,
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the direct lane collects");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert_eq!(
        bridged, direct,
        "the two lanes answer the same body — the routing only swaps the transport"
    );
}

/// U19-A4 (D2 through the real client): another account's session (the
/// book's owner is `sessionid=a`; this session carries `sessionid=b`)
/// never owns the profile — the request walks the current signed direct
/// chain, the window host never even opens.
#[tokio::test]
async fn a_non_owner_session_degrades_to_the_direct_chain_through_the_real_client() {
    let server = MockServer::start(web_serves_clean_detail());
    let other_account = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=b; ttwid=t; UIFID_TEMP=u1"
    ));
    let host = Arc::new(ScriptedHost::ready());
    let bridge = mock_lane_client(Arc::clone(&host), owner_book());

    let meta = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge),
        "7350000000000000001",
        Some(&other_account),
    )
    .await
    .expect("the degraded request collects over the direct chain");

    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert_eq!(host.ensured(), 0, "the window never opens for a non-owner");
    assert!(host.dispatched().is_empty());
}

/// U19-A4 (D5 through the real client): an unusable window (the open
/// fails) degrades the request to the direct chain and cools the bridge
/// down for the rest of the run — the facts answer unavailable and the
/// second request walks the direct chain without touching the host
/// again.
#[tokio::test]
async fn an_unusable_window_cools_the_mock_lane_client_down() {
    let server = MockServer::start(web_serves_clean_detail());
    let session = logged_in_session();
    let host = Arc::new(ScriptedHost::failing(BridgeError::PageLoadFailed));
    let book = owner_book();
    let bridge = mock_lane_client(Arc::clone(&host), Arc::clone(&book));

    let first = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge.clone()),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the degraded request collects over the direct chain");
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert_eq!(host.ensured(), 1, "the open was attempted once");

    // D5's cooldown surfaces through the facts and refuses without a
    // second open attempt.
    let facts = bridge.route_facts(Some(&session));
    assert!(
        facts.account_is_profile_owner,
        "the owner arm is the book's"
    );
    assert!(!facts.bridge_available, "the cooldown answers unavailable");

    let second = fetch_with_bridge(
        mock_client(server.addr),
        Some(bridge),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the cooled run collects over the direct chain");
    assert_eq!(
        first, second,
        "the degraded and the cooled requests answer the same direct body"
    );
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 2);
    assert_eq!(host.ensured(), 1, "the cooled run never retries the open");
}
