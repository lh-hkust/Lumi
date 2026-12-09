//! T U.10 automated scenarios (trial feedback #4): the nickname
//! resolution lane — the landed login's default label.
//!
//! * **The fixture table** — the user-info answer shapes the resolver
//!   meets, table-driven over a loopback mock (the `account_paste`
//!   probe-harness pattern: a hand-rolled one-shot HTTP listener, no
//!   new dev-dependencies): a nickname answer resolves, a
//!   missing-field answer misses, a non-JSON answer misses, a
//!   login-required answer misses, a non-200 answer misses, and a
//!   dropped connection misses — **none of them errors** (the
//!   degrade rule: a miss is `None`, never a failure the landing
//!   would propagate).
//! * **The request shape** — the resolver's request rides the
//!   user-info lane's own shape: the WEB_HEADERS block plus the
//!   landed cookie header, unsigned (the same bytes
//!   `list.rs::resolve_own_sec_uid` sends); the recorded request
//!   reads the values back.
//! * **The budget** — a never-answering endpoint times the wrap out:
//!   the exact `Err(_)` shape the landing's `default_label` (the
//!   `NICKNAME_BUDGET` wrap in `login.rs`, pinned by that module's own
//!   landing tests) turns into the degrade `None` — the resolver itself
//!   can never fail the landing.
//! * **N1-style redaction** — the lane's log output under the app's
//!   own redacting writer carries no cookie plaintext. The suite
//!   serializes through a static mutex (see [`SERIALIZE`]): tracing's
//!   process-wide callsite cache would otherwise let a no-op thread
//!   starve the capturing test's subscriber.
//!
//! The in-memory store + static master key keep the suite off the real
//! database and the real OS credential vault; the loopback endpoint
//! keeps it off the real platform (the endpoint contract is the
//! ASSUMPTION the `profile` docs flag — the L5 smoke verifies the
//! live route).

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use lumicatch_lib::account::cookies::{KeyCookies, COOKIE_WHITELIST};
use lumicatch_lib::account::profile::{DouyinNicknameResolver, NicknameResolver};
use lumicatch_lib::utils::redact::RedactingMakeWriter;

/// Serializes this binary's tests.
///
/// `tracing`'s callsite-interest cache is process-wide: a thread whose
/// default dispatch is the no-op (every test that runs the resolver
/// without a capturing subscriber) can cache the resolver's
/// classification callsite as never for the whole process, and a
/// capturing subscriber on another thread then silently drops its
/// events (the same observed shape `tests/account_login.rs` documents —
/// its SERIALIZE guard's rationale, quoted here because the same
/// hazard hits this suite the moment the N1 test runs in parallel
/// with the fixture table). The lock keeps the capturing test's
/// subscriber window free of competing no-op flows.
static SERIALIZE: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// The mock endpoint (the account_paste probe-harness pattern)
// ---------------------------------------------------------------------------

/// One answer the mock endpoint serves: a status line's code, the
/// headers' content type, and the raw body bytes (`None` = drop the
/// connection instead of answering — the transport injection).
#[derive(Clone)]
enum Answer {
    /// `status` + `Content-Type: application/json` + the body.
    Json { status: u16, body: Vec<u8> },
    /// A non-JSON 200 body.
    Text { body: Vec<u8> },
    /// Read the request, then drop the connection without answering.
    Drop,
    /// Read the request, then never answer (the stall injection).
    Stall,
}

/// One recorded user-info request: the path, the Cookie header, the
/// user agent, the referer.
#[derive(Clone)]
struct RecordedProfile {
    path: String,
    cookie: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
}

/// Serves one user-info answer per call on `listener`, recording every
/// request into `log`.
async fn serve_profile(
    listener: TcpListener,
    answer: Answer,
    log: Arc<Mutex<Vec<RecordedProfile>>>,
) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let answer = answer.clone();
        let log = Arc::clone(&log);
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let read = match stream.read(&mut buf).await {
                Ok(read) => read,
                Err(_) => return,
            };
            if read == 0 {
                return;
            }
            let head = String::from_utf8_lossy(&buf[..read]);
            let mut lines = head.split("\r\n");
            let request_line = lines.next().unwrap_or_default();
            let mut request = request_line.split_whitespace();
            let _method = request.next();
            let path = request.next().unwrap_or_default().to_owned();
            let mut cookie = None;
            let mut user_agent = None;
            let mut referer = None;
            for line in lines {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                let name = name.trim().to_ascii_lowercase();
                let value = value.trim().to_owned();
                match name.as_str() {
                    "cookie" => cookie = Some(value),
                    "user-agent" => user_agent = Some(value),
                    "referer" => referer = Some(value),
                    _ => {}
                }
            }
            log.lock().expect("profile log").push(RecordedProfile {
                path,
                cookie,
                user_agent,
                referer,
            });
            match answer {
                Answer::Json { status, body } => {
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                }
                Answer::Text { body } => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                }
                Answer::Drop => {
                    drop(stream);
                }
                Answer::Stall => {
                    std::future::pending::<()>().await;
                }
            }
        });
    }
}

/// The landed cookie set the resolver reads over — the whitelisted
/// keys with identifiable `nick-…` values.
fn landed_cookies() -> KeyCookies {
    let pairs: Vec<(String, String)> = COOKIE_WHITELIST
        .iter()
        .map(|name| (name.to_string(), format!("nick-{name}-value")))
        .collect();
    KeyCookies::from_pairs(pairs)
}

/// The fixture table's nickname answers, as JSON bodies.
fn body_with_nickname(nickname: &str) -> Vec<u8> {
    serde_json::json!({
        "status_code": 0,
        "data": {"user": {"sec_uid": "MS4wLjABmock", "nickname": nickname}}
    })
    .to_string()
    .into_bytes()
}

// ---------------------------------------------------------------------------
// U10 — the fixture table (success / missing field / non-JSON / refusal
// / non-200 / transport), all answering Option, never an error
// ---------------------------------------------------------------------------

/// The user-info fixture table: every answer shape the lane can meet,
/// and the `Option<String>` it must resolve to. A miss is `None` —
/// the degrade signal — never an error the landing would propagate
/// (the resolver's own contract: `nickname` cannot fail).
#[allow(clippy::await_holding_lock)] // see SERIALIZE's docs
#[tokio::test]
async fn the_user_info_fixture_table_answers_option_never_error() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    struct Case {
        name: &'static str,
        answer: Answer,
        expected: Option<&'static str>,
    }
    // The login-required body the shared classifier reads.
    let login_required = serde_json::json!({"status_code": 2483, "status_msg": "请先登录后再试"})
        .to_string()
        .into_bytes();
    let cases = vec![
        Case {
            name: "a nickname answer resolves",
            answer: Answer::Json {
                status: 200,
                body: body_with_nickname("拾光用户"),
            },
            expected: Some("拾光用户"),
        },
        Case {
            name: "a missing-field answer misses",
            answer: Answer::Json {
                status: 200,
                body: serde_json::json!({"status_code": 0, "data": {"user": {}}})
                    .to_string()
                    .into_bytes(),
            },
            expected: None,
        },
        Case {
            name: "a non-JSON answer misses",
            answer: Answer::Text {
                body: b"<html>not json</html>".to_vec(),
            },
            expected: None,
        },
        Case {
            name: "a login-required answer misses (the session shape)",
            answer: Answer::Json {
                status: 200,
                body: login_required,
            },
            expected: None,
        },
        Case {
            name: "a non-200 answer misses",
            answer: Answer::Json {
                status: 403,
                body: b"{}".to_vec(),
            },
            expected: None,
        },
        Case {
            name: "a dropped connection misses",
            answer: Answer::Drop,
            expected: None,
        },
    ];
    for case in cases {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("the mock endpoint binds");
        let addr = listener.local_addr().expect("the mock address");
        let log = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(serve_profile(listener, case.answer, Arc::clone(&log)));
        let endpoint = url::Url::parse(&format!("http://{addr}/aweme/v1/web/im/user/info/"))
            .expect("the mock endpoint URL parses");
        let resolver = DouyinNicknameResolver::with_endpoint(endpoint);
        let answer = resolver.nickname(&landed_cookies()).await;
        assert_eq!(
            answer.as_deref(),
            case.expected,
            "fixture case {:?}: the resolver answers Option, never an error",
            case.name
        );
    }
}

/// The request shape contract: the resolver's user-info request rides
/// the lane's own shape — the WEB_HEADERS block plus the landed cookie
/// header, unsigned (the same bytes `list.rs::resolve_own_sec_uid`
/// sends; no query, no sign artifacts).
#[allow(clippy::await_holding_lock)] // see SERIALIZE's docs
#[tokio::test]
async fn the_request_rides_the_user_info_lane_shape() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock endpoint binds");
    let addr = listener.local_addr().expect("the mock address");
    let log = Arc::new(Mutex::new(Vec::new()));
    let answer = Answer::Json {
        status: 200,
        body: body_with_nickname("请求形状用户"),
    };
    tokio::spawn(serve_profile(listener, answer, Arc::clone(&log)));
    let endpoint = url::Url::parse(&format!("http://{addr}/aweme/v1/web/im/user/info/"))
        .expect("the mock endpoint URL parses");
    let resolver = DouyinNicknameResolver::with_endpoint(endpoint);
    assert_eq!(
        resolver.nickname(&landed_cookies()).await.as_deref(),
        Some("请求形状用户")
    );

    let recorded = log.lock().expect("profile log").clone();
    assert_eq!(recorded.len(), 1, "one user-info round-trip");
    assert_eq!(
        recorded[0].path, "/aweme/v1/web/im/user/info/",
        "the route, no query"
    );
    // The cookie header carries the landed values (the one sanctioned
    // egress — this is where the values ride, nowhere else).
    assert!(recorded[0]
        .cookie
        .as_deref()
        .unwrap_or_default()
        .contains("sessionid=nick-sessionid-value"));
    // The web chain's header block (the bytes the lane sends).
    assert!(recorded[0]
        .user_agent
        .as_deref()
        .unwrap_or_default()
        .starts_with("Mozilla/"));
    assert_eq!(
        recorded[0].referer.as_deref(),
        Some("https://www.douyin.com/?recommend=1")
    );
}

// ---------------------------------------------------------------------------
// The timeout — the resolver's own client-level stall
// ---------------------------------------------------------------------------

/// A stalling endpoint: a never-answering user-info route times the
/// wrap out — the exact `Err(_)` shape the landing's
/// `default_label` (the `NICKNAME_BUDGET` wrap) turns into `None`.
/// The pinned halves: the wrap cuts the stall at the budget (not the
/// resolver's own client-side 10s), and the cut is a degrade signal,
/// never an error that escapes the landing (`login.rs`'s landing
/// tests pin the same seam at the landing level).
#[allow(clippy::await_holding_lock)] // see SERIALIZE's docs
#[tokio::test]
async fn a_stalling_endpoint_misses_after_the_budget() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the stalling endpoint binds");
    let addr = listener.local_addr().expect("the stalling address");
    let log = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(serve_profile(listener, Answer::Stall, log));
    let endpoint = url::Url::parse(&format!("http://{addr}/aweme/v1/web/im/user/info/"))
        .expect("the stalling endpoint URL parses");
    let resolver = DouyinNicknameResolver::with_endpoint(endpoint);
    // The landing's own wrap (login::default_label) with a test-tight
    // budget: the stall times the wrap out — the exact shape the
    // landing's own `default_label` turns into `None` (its `Err(_)`
    // arm). The test asserts both halves of that contract: the wrap
    // cuts (not the client's own 10s), and the cut is the degrade
    // signal the landing consumes.
    let started = std::time::Instant::now();
    let answer = tokio::time::timeout(
        Duration::from_millis(300),
        resolver.nickname(&landed_cookies()),
    )
    .await;
    let elapsed = started.elapsed();
    // The wrap cut the stall into the `Err(_)` the landing's
    // `default_label` maps to `None` — never a hang, never an error
    // that escapes the landing.
    assert!(
        answer.is_err(),
        "a stall must time the budget out (the landing's degrade arm): {answer:?}"
    );
    // The wrap cut the stall (never answering), not the resolver's
    // client-side 10s budget.
    assert!(
        elapsed < Duration::from_secs(5),
        "the budget cuts the stall: {elapsed:?}"
    );
}

// ---------------------------------------------------------------------------
// N1 — the lane's logs never carry cookie plaintext (INV-ACC-01)
// ---------------------------------------------------------------------------

/// A shared sink the test reads its captured log back through.
#[derive(Clone)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Vec::new())))
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().expect("the sink lock").clone())
            .expect("the captured log is UTF-8")
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the sink lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// N1 [自动] (INV-ACC-01): the nickname lane's log output — captured
/// through the app's own redacting writer — carries no cookie
/// plaintext (the resolver logs verdicts only; the values ride the
/// request, never a log line).
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — see SERIALIZE's docs
#[tokio::test]
async fn the_nickname_lane_logs_never_carry_cookie_plaintext() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock endpoint binds");
    let addr = listener.local_addr().expect("the mock address");
    let answer = Answer::Json {
        status: 200,
        body: body_with_nickname("脱敏用户"),
    };
    tokio::spawn(serve_profile(
        listener,
        answer,
        Arc::new(Mutex::new(Vec::new())),
    ));
    let endpoint = url::Url::parse(&format!("http://{addr}/aweme/v1/web/im/user/info/"))
        .expect("the mock endpoint URL parses");

    // The capturing subscriber over the app's own redacting writer.
    let sink = SharedBuffer::new();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(RedactingMakeWriter::new(sink.clone()))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let resolver = DouyinNicknameResolver::with_endpoint(endpoint);
    assert_eq!(
        resolver.nickname(&landed_cookies()).await.as_deref(),
        Some("脱敏用户")
    );

    let log_text = sink.text();
    // (a) every landed cookie value is absent.
    for name in COOKIE_WHITELIST {
        assert!(
            !log_text.contains(&format!("nick-{name}-value")),
            "the log must not carry {name}'s value"
        );
    }
    // (b) no `name=value` cookie shape survived.
    for pattern in ["sessionid=", "ttwid=", "sid_guard="] {
        assert!(
            !log_text.contains(pattern),
            "the log must not carry a {pattern}… shape"
        );
    }
    // (c) the lane's own classification line is present (the scan is
    // over a live log, not an empty one).
    assert!(log_text.contains("nickname resolution classified"));
}
