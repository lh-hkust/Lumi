//! FR-AC-03 automated scenarios (T 4.8): the cookies.txt import minus
//! the dialog.
//!
//! * **Parse (table-driven)** — every shape a browser export produces:
//!   the `# Netscape HTTP Cookie File` header and comments, the
//!   `#HttpOnly_` prefix, CRLF line endings, a byte-order mark, session
//!   cookies, expired cookies, other domains, `=` inside values, and the
//!   bad lines (wrong field count, a non-tab line, a bad expiry, a bad
//!   flag, an empty name) — skipped and reported by number, never fatal.
//! * **The refusals** — empty, not Netscape (with the first bad line
//!   numbers), no platform-domain cookie, missing login markers (A2's
//!   named fields): each a distinct, specific reason.
//! * **A1** — a standard Netscape file over a **valid probe answer**
//!   lands one `active` account holding the platform domain's cookies
//!   only (他域忽略), as ciphertext — never plaintext.
//! * **A2** — a non-Netscape text and an empty file each fail with
//!   their reason; nothing is stored and **no probe request is sent**.
//! * **The validation states** — a stale session refuses as invalid, an
//!   unreachable probe refuses as unverifiable; nothing is stored.
//! * **N1-style redaction** — the full flow under the app's own
//!   redacting writer: no imported cookie value ever reaches the log.
//! * **The command surface** — the IPC wrapper's outcome DTO, its
//!   refusal codes, and the line numbers a format refusal carries.
//!
//! The in-memory store + the static master key keep the suite off the
//! real database and the real OS credential vault; the loopback
//! endpoint keeps it off the real platform.

use std::io::Write;
use std::sync::{Arc, Mutex};

use lumicatch_lib::account::cookies::{KeyCookies, COOKIE_WHITELIST};
use lumicatch_lib::account::cookies_txt::{
    import_cookies_txt, parse_cookies_txt, CookiesTxtError, CookiesTxtParseError,
};
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::probe::{DouyinSessionProbe, ProbeError, ProbeOutcome, SessionProbe};
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::{AccountService, NoAccountBindings, SessionStatus};
use lumicatch_lib::ui::account::import_cookies_txt as import_cookies_txt_command;
use lumicatch_lib::utils::redact::RedactingMakeWriter;

use tauri::Manager;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The parse suite's clock: a fixed "now" the expiry column is judged
/// against.
const NOW: i64 = 1_800_000_000;
/// An expiry comfortably after `NOW`.
const LATER: i64 = NOW + 86_400;
/// An expiry comfortably before it.
const EARLIER: i64 = NOW - 86_400;

/// One well-formed line of the Netscape format.
fn line(domain: &str, name: &str, value: &str, expires: i64) -> String {
    format!("{domain}\tTRUE\t/\tFALSE\t{expires}\t{name}\t{value}")
}

/// A standard browser export: the header, comments, an HTTP-only pair,
/// platform cookies, and two other sites' cookies.
fn standard_file() -> String {
    [
        "# Netscape HTTP Cookie File".to_owned(),
        "# https://curl.se/docs/http-cookies.html".to_owned(),
        "".to_owned(),
        "#HttpOnly_.douyin.com\tTRUE\t/\tTRUE\t1900000000\tsessionid\ttxt-valid".to_owned(),
        "#HttpOnly_.douyin.com\tTRUE\t/\tTRUE\t1900000000\tsessionid_ss\ttxt-ss-value".to_owned(),
        line(".douyin.com", "ttwid", "txt-ttwid-value", LATER),
        line("www.douyin.com", "msToken", "txt-mtoken==", 0),
        line("douyin.com", "UIFID", "txt-uifid-value", LATER),
        line(".douyin.com", "__security_mc_2bf0", "txt-mc-value", LATER),
        line(".example.com", "tracker", "other-domain-value", LATER),
        line(".google.com", "sid", "other-google-value", LATER),
    ]
    .join("\n")
}

// ---------------------------------------------------------------------------
// The parse suite (pure, table-driven)
// ---------------------------------------------------------------------------

/// The file text each case feeds and what the parse must answer.
struct ParseCase {
    name: &'static str,
    text: String,
    /// The cookie names the parse retains, in retention order.
    retained: Vec<&'static str>,
    /// The bad line numbers it reports.
    bad_lines: Vec<usize>,
    /// Cookies of other domains.
    other_domain: usize,
    /// Expired platform cookies.
    expired: usize,
}

#[test]
fn the_parse_table_drives_every_exporter_shape() {
    let cases = vec![
        ParseCase {
            name: "a standard export: header, comments, blank line, HTTP-only prefix",
            text: standard_file(),
            retained: vec![
                "sessionid",
                "sessionid_ss",
                "ttwid",
                "msToken",
                "UIFID",
                "__security_mc_2bf0",
            ],
            bad_lines: vec![],
            other_domain: 2,
            expired: 0,
        },
        ParseCase {
            name: "CRLF line endings and a byte-order mark survive",
            text: format!(
                "\u{feff}# Netscape HTTP Cookie File\r\n{}\r\n{}\r\n",
                line(".douyin.com", "sessionid", "one", 0),
                line(".douyin.com", "ttwid", "two", LATER)
            ),
            retained: vec!["sessionid", "ttwid"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 0,
        },
        ParseCase {
            name: "a mixed-case HTTP-only prefix is recognized",
            text: format!(
                "#Httponly_.douyin.com\tTRUE\t/\tTRUE\t0\tsessionid\tv\n{}",
                line(".douyin.com", "ttwid", "t", 0)
            ),
            retained: vec!["sessionid", "ttwid"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 0,
        },
        ParseCase {
            name: "a session cookie (expiry 0) is kept; an expired one is dropped and counted",
            text: format!(
                "{}\n{}\n{}",
                line(".douyin.com", "sessionid", "v", 0),
                line(".douyin.com", "ttwid", "old", EARLIER),
                line(".douyin.com", "msToken", "fresh", LATER)
            ),
            retained: vec!["sessionid", "msToken"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 1,
        },
        ParseCase {
            name: "the TRUE / FALSE flags are case-insensitive",
            text: ".douyin.com\ttrue\t/\tFalse\t0\tsessionid\tv".to_owned(),
            retained: vec!["sessionid"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 0,
        },
        ParseCase {
            name: "'=' inside a value stays whole (base64 padding)",
            text: format!(
                "{}\n{}",
                line(".douyin.com", "sessionid", "abc==", 0),
                line(".douyin.com", "ttwid", "padded=1234=", 0)
            ),
            retained: vec!["sessionid", "ttwid"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 0,
        },
        ParseCase {
            name: "a duplicate name keeps the last value",
            text: format!(
                "{}\n{}",
                line(".douyin.com", "sessionid", "first", 0),
                line(".douyin.com", "sessionid", "last", 0)
            ),
            retained: vec!["sessionid"],
            bad_lines: vec![],
            other_domain: 0,
            expired: 0,
        },
        ParseCase {
            name: "bad lines are skipped and reported by number, never fatal",
            text: [
                "# a comment is not a bad line".to_owned(),
                "too few fields\tTRUE\t/\tFALSE\t0\tsid".to_owned(),
                line(".douyin.com", "sessionid", "v", 0),
                "sessionid=v; ttwid=t".to_owned(),
                line(".douyin.com", "ttwid", "soon", 0).replace("\t0\t", "\tsoon\t"),
                ".douyin.com\tYES\t/\tFALSE\t0\tsid\tv".to_owned(),
                ".douyin.com\tTRUE\t/\tFALSE\t0\t\tv".to_owned(),
                line(".douyin.com", "ttwid", "t", LATER),
            ]
            .join("\n"),
            retained: vec!["sessionid", "ttwid"],
            bad_lines: vec![2, 4, 5, 6, 7],
            other_domain: 0,
            expired: 0,
        },
    ];
    for case in cases {
        let parsed = parse_cookies_txt(&case.text, "douyin.com", NOW)
            .unwrap_or_else(|error| panic!("{}: the parse refused: {error:?}", case.name));
        let names: Vec<&str> = parsed.cookies.names().collect();
        assert_eq!(names, case.retained, "{}: retained names", case.name);
        assert_eq!(parsed.bad_lines, case.bad_lines, "{}: bad lines", case.name);
        assert_eq!(
            parsed.other_domain, case.other_domain,
            "{}: other domain",
            case.name
        );
        assert_eq!(parsed.expired, case.expired, "{}: expired", case.name);
        assert!(
            parsed.cookies.is_logged_in(),
            "{}: the markers survived",
            case.name
        );
    }
}

#[test]
fn the_parse_refusals_carry_specific_reasons() {
    // Empty: nothing, whitespace, a lone byte-order mark.
    for empty in ["", " \r\n\t\n", "\u{feff}"] {
        assert_eq!(
            parse_cookies_txt(empty, "douyin.com", NOW).unwrap_err(),
            CookiesTxtParseError::Empty,
            "{empty:?}"
        );
    }

    // Not Netscape: a pasted Cookie header, a JSON blob, and a file
    // whose every cookie line is malformed. The refusal names the first
    // bad line numbers (at most five) and counts the rest.
    let pasted = "Cookie: sessionid=txt-valid; ttwid=t".to_owned();
    assert_eq!(
        parse_cookies_txt(&pasted, "douyin.com", NOW).unwrap_err(),
        CookiesTxtParseError::NotNetscape {
            first_bad: vec![1],
            bad_lines: 1,
        }
    );
    let mut json = "{\"cookies\": [".to_owned();
    for n in 1..=8 {
        json.push_str(&format!("{{\"name\": \"c{n}\"}},\n"));
    }
    json.push_str("]}");
    assert_eq!(
        parse_cookies_txt(&json, "douyin.com", NOW).unwrap_err(),
        CookiesTxtParseError::NotNetscape {
            first_bad: vec![1, 2, 3, 4, 5],
            bad_lines: 9,
        }
    );
    // A header-only file (comments, no cookie line).
    assert_eq!(
        parse_cookies_txt(
            "# Netscape HTTP Cookie File\n# nothing else",
            "douyin.com",
            NOW
        )
        .unwrap_err(),
        CookiesTxtParseError::NotNetscape {
            first_bad: Vec::new(),
            bad_lines: 0,
        }
    );

    // No platform-domain cookie: everything for other sites, or expired.
    assert_eq!(
        parse_cookies_txt(
            &format!(
                "{}\n{}",
                line(".example.com", "sessionid", "x", LATER),
                line(".other.net", "sid", "y", LATER)
            ),
            "douyin.com",
            NOW
        )
        .unwrap_err(),
        CookiesTxtParseError::NoPlatformCookies {
            other_domain: 2,
            expired: 0,
        }
    );
    assert_eq!(
        parse_cookies_txt(
            &format!(
                "{}\n{}",
                line(".douyin.com", "sessionid", "x", EARLIER),
                line(".douyin.com", "ttwid", "y", EARLIER)
            ),
            "douyin.com",
            NOW
        )
        .unwrap_err(),
        CookiesTxtParseError::NoPlatformCookies {
            other_domain: 0,
            expired: 2,
        }
    );

    // Missing login markers: the names list is exactly the login keys
    // (the markers of another domain do not count).
    let refusal = parse_cookies_txt(
        &format!(
            "{}\n{}",
            line(".douyin.com", "ttwid", "device", LATER),
            line(".example.com", "sessionid", "foreign", LATER)
        ),
        "douyin.com",
        NOW,
    )
    .unwrap_err();
    assert_eq!(
        refusal,
        CookiesTxtParseError::MissingLoginKeys {
            missing: vec!["sessionid", "sessionid_ss"],
        }
    );
    // Any ONE non-empty marker suffices — no refusal.
    assert!(parse_cookies_txt(
        &format!(
            "{}\n{}",
            line(".douyin.com", "sessionid_ss", "only-marker", 0),
            line(".douyin.com", "ttwid", "device", 0)
        ),
        "douyin.com",
        NOW
    )
    .is_ok());
    // The refusal text names the fields and never a value.
    let text = refusal.to_string();
    assert!(text.contains("sessionid"), "the refusal names the fields");
    assert!(!text.contains("device") && !text.contains("foreign"));
}

// ---------------------------------------------------------------------------
// The loopback probe endpoint (a hand-rolled recording server)
// ---------------------------------------------------------------------------

/// Serves the probe endpoint: `sessionid=txt-valid` answers the web
/// API's 200 OK body, `sessionid=txt-stale` answers the login-required
/// body; every request's Cookie header is recorded.
async fn serve_probe(listener: TcpListener, requests: Arc<Mutex<Vec<Option<String>>>>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let requests = Arc::clone(&requests);
        tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let read = match stream.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                raw.extend_from_slice(&chunk[..read]);
                if raw.windows(4).any(|window| window == b"\r\n\r\n") || raw.len() > 64 * 1024 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&raw);
            let cookie = text.split("\r\n").find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("cookie")
                    .then(|| value.trim().to_owned())
            });
            let carried = cookie.clone().unwrap_or_default();
            let body = if carried.contains("sessionid=txt-stale") {
                r#"{"status_code": 2483, "status_msg": "请先登录"}"#.to_owned()
            } else {
                r#"{"status_code": 0, "user_info": {"uid": "1"}}"#.to_owned()
            };
            requests.lock().expect("probe log").push(cookie);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

/// A server that drops every connection — the network-failure injection.
async fn serve_dead(listener: TcpListener) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let mut chunk = [0u8; 2048];
        let _ = stream.read(&mut chunk).await;
        drop(stream);
    }
}

/// Binds a probe server; answers its URL and the request log.
async fn probe_server() -> (String, Arc<Mutex<Vec<Option<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(serve_probe(listener, Arc::clone(&requests)));
    (format!("http://{addr}/probe"), requests)
}

/// The harness: an in-memory store + cipher, and the probe pointed at
/// the given loopback endpoint.
struct Harness {
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    probe: Arc<DouyinSessionProbe>,
}

impl Harness {
    fn with_endpoint(url: &str) -> Self {
        Self {
            store: Arc::new(AccountStore::open_in_memory().expect("the store opens")),
            cipher: Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher")),
            probe: Arc::new(DouyinSessionProbe::with_endpoint(
                url::Url::parse(url).expect("the loopback endpoint parses"),
            )),
        }
    }

    async fn import(
        &self,
        text: &str,
    ) -> Result<lumicatch_lib::account::CookiesTxtOutcome, CookiesTxtError> {
        import_cookies_txt(
            Arc::clone(&self.store),
            Arc::clone(&self.cipher),
            Arc::clone(&self.probe) as Arc<dyn SessionProbe>,
            text,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// FR-AC-03-A1 / A2 / the validation states
// ---------------------------------------------------------------------------

/// A1 [自动]: Given 标准 Netscape cookies.txt When 导入 Then 平台域
/// Cookie 入库（密文）、他域忽略.
#[tokio::test]
async fn fr_ac_03_a1_a_standard_file_lands_the_platform_cookies_only() {
    let (url, requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);

    let outcome = harness
        .import(&standard_file())
        .await
        .expect("the import lands");
    assert_eq!(outcome.account.platform, "douyin");
    assert_eq!(outcome.account.status, SessionStatus::Active);
    assert_eq!(harness.store.count().expect("count"), 1);
    // 平台域 Cookie 入库: the six retained platform cookies; 他域忽略:
    // the two foreign ones are counted, never stored.
    assert_eq!(outcome.imported, 6);
    assert_eq!(outcome.other_domain, 2);
    assert!(outcome.bad_lines.is_empty());

    // Cookie 密文落库: the ciphertext carries none of the values.
    let sealed = harness
        .store
        .sealed_cookies(&outcome.account.account_id)
        .expect("the row reads")
        .expect("the row exists");
    let ciphertext = String::from_utf8_lossy(&sealed.ciphertext);
    for value in [
        "txt-valid",
        "txt-ss-value",
        "txt-ttwid-value",
        "txt-mtoken==",
        "other-domain-value",
        "other-google-value",
    ] {
        assert!(
            !ciphertext.contains(value),
            "the ciphertext must not carry {value}"
        );
    }
    // The sealed set opens in memory with the platform cookies only.
    let opened = harness
        .cipher
        .open(&outcome.account.account_id, "douyin", &sealed)
        .expect("the sealed set opens in memory");
    assert!(opened.starts_with("sessionid=txt-valid"));
    for pair in [
        "ttwid=txt-ttwid-value",
        "UIFID=txt-uifid-value",
        "msToken=txt-mtoken==",
    ] {
        assert!(opened.contains(pair), "the opened header must carry {pair}");
    }
    assert!(
        !opened.contains("other-domain-value") && !opened.contains("tracker"),
        "another site's cookie never enters the store"
    );
    assert_eq!(
        KeyCookies::from_cookie_header(&opened).len(),
        6,
        "the round trip keeps exactly the imported set"
    );

    // The probe request carried the platform cookies — and nothing of
    // the other sites.
    let recorded = requests.lock().expect("probe log").clone();
    assert_eq!(recorded.len(), 1);
    let cookie = recorded[0].clone().unwrap_or_default();
    assert!(cookie.contains("sessionid=txt-valid"));
    assert!(!cookie.contains("tracker="), "他域 Cookie 不随请求发送");
}

/// A2 [自动]: Given 非 Netscape/空文件 When 导入 Then 失败并说明原因 —
/// nothing is stored, and the refusal fires before any network touch.
#[tokio::test]
async fn fr_ac_03_a2_non_netscape_and_empty_files_fail_with_the_reason() {
    let (url, requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);

    // An empty file.
    let refusal = harness.import("").await.expect_err("empty refuses");
    assert!(matches!(
        refusal,
        CookiesTxtError::Parse(CookiesTxtParseError::Empty)
    ));
    // Not Netscape: a pasted Cookie header, a JSON blob, and an
    // all-malformed file each name the format (and the first bad lines).
    for text in [
        "Cookie: sessionid=txt-valid; ttwid=t".to_owned(),
        "{\"sessionid\": \"txt-valid\"}".to_owned(),
        "sessionid txt-valid\nthis is not cookies.txt".to_owned(),
    ] {
        let refusal = harness
            .import(&text)
            .await
            .expect_err("not Netscape refuses");
        assert!(
            matches!(
                refusal,
                CookiesTxtError::Parse(CookiesTxtParseError::NotNetscape { .. })
            ),
            "{text:?}"
        );
        let spoken = refusal.to_string();
        assert!(
            spoken.contains("Netscape"),
            "the reason names the format: {spoken}"
        );
    }
    // The all-malformed file's refusal names its lines.
    let refusal = harness
        .import("sessionid txt-valid\nnot a cookie line")
        .await
        .expect_err("not Netscape refuses");
    assert!(matches!(
        refusal,
        CookiesTxtError::Parse(CookiesTxtParseError::NotNetscape { first_bad, bad_lines: 2 })
            if first_bad == vec![1, 2]
    ));

    assert_eq!(harness.store.count().expect("count"), 0, "nothing stored");
    assert!(
        requests.lock().expect("probe log").is_empty(),
        "the refusals fired before the probe"
    );
}

/// Bad lines do not sink an otherwise valid file: they are skipped and
/// the outcome reports their numbers.
#[tokio::test]
async fn bad_lines_are_skipped_and_reported_not_fatal() {
    let (url, _requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);
    let text = format!(
        "# Netscape HTTP Cookie File\n{}\nthis line is broken\n{}\n",
        line("#HttpOnly_.douyin.com", "sessionid", "txt-valid", LATER),
        line(".douyin.com", "ttwid", "txt-ttwid-value", LATER)
    );
    let outcome = harness.import(&text).await.expect("the import lands");
    assert_eq!(outcome.imported, 2);
    assert_eq!(outcome.bad_lines, vec![3]);
    assert_eq!(harness.store.count().expect("count"), 1);
}

/// A file whose platform cookies parse but carry no login marker
/// refuses before the probe, naming the fields.
#[tokio::test]
async fn a_file_without_the_login_markers_refuses_before_the_probe() {
    let (url, requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);
    let text = format!(
        "{}\n{}",
        line(".douyin.com", "ttwid", "device", LATER),
        line(".example.com", "sessionid", "foreign", LATER)
    );
    let refusal = harness.import(&text).await.expect_err("no marker refuses");
    assert!(matches!(
        refusal,
        CookiesTxtError::Parse(CookiesTxtParseError::MissingLoginKeys { missing })
            if missing == vec!["sessionid", "sessionid_ss"]
    ));
    assert_eq!(harness.store.count().expect("count"), 0);
    assert!(requests.lock().expect("probe log").is_empty());
}

/// The validation states: a stale session refuses as invalid, an
/// unreachable probe refuses as unverifiable — nothing is stored.
#[tokio::test]
async fn a_stale_session_refuses_and_an_unreachable_probe_refuses() {
    let (url, _requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);
    let mut stale = standard_file();
    stale = stale.replace("sessionid\ttxt-valid", "sessionid\ttxt-stale");
    let refusal = harness
        .import(&stale)
        .await
        .expect_err("the stale session refuses");
    assert!(matches!(refusal, CookiesTxtError::InvalidSession));
    assert_eq!(harness.store.count().expect("count"), 0);

    let dead = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the dead probe binds");
    let dead_addr = dead.local_addr().expect("the address");
    tokio::spawn(serve_dead(dead));
    let harness = Harness::with_endpoint(&format!("http://{dead_addr}/probe"));
    let refusal = harness
        .import(&standard_file())
        .await
        .expect_err("the unreachable probe refuses");
    assert!(matches!(refusal, CookiesTxtError::Unverifiable(_)));
    assert_eq!(harness.store.count().expect("count"), 0);
}

// ---------------------------------------------------------------------------
// N1-style redaction (INV-ACC-01)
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
        self.0.lock().expect("sink lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The import flow under the app's own redacting writer: no imported
/// cookie value reaches the log — through the parse report (counts and
/// line numbers only) and the landing (key names only).
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — the account_paste suite's
/// discipline (the callsite-interest cache is process-wide)
#[tokio::test]
async fn the_import_flow_never_logs_cookie_values() {
    static SERIALIZE: Mutex<()> = Mutex::new(());
    let _serial = SERIALIZE.lock().expect("the serialization lock");

    let sink = SharedBuffer::new();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(RedactingMakeWriter::new(sink.clone()))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let (url, _requests) = probe_server().await;
    let harness = Harness::with_endpoint(&url);
    // A landing with a bad line and a foreign cookie (both log paths
    // fire), then a refusal.
    let mut text = standard_file();
    text.push_str("\nthis line is broken");
    let landed = harness.import(&text).await.expect("the import lands");
    assert_eq!(landed.bad_lines, vec![12]);
    let refusal = harness
        .import(&line(".douyin.com", "ttwid", "device-secret", LATER))
        .await
        .expect_err("the refusal path also logs");
    let _ = refusal.to_string();

    let log_text = sink.text();
    for value in [
        "txt-valid",
        "txt-ss-value",
        "txt-ttwid-value",
        "txt-mtoken==",
        "txt-uifid-value",
        "txt-mc-value",
        "other-domain-value",
        "device-secret",
    ] {
        assert!(!log_text.contains(value), "the log must not carry {value}");
    }
    for pattern in ["sessionid=", "ttwid=", "UIFID="] {
        assert!(
            !log_text.contains(pattern),
            "the log must not carry a {pattern}… shape"
        );
    }
}

// ---------------------------------------------------------------------------
// The command surface (IPC)
// ---------------------------------------------------------------------------

/// A scripted probe: answers one fixed verdict, no network.
struct ScriptedProbe {
    answer: Result<ProbeOutcome, ProbeError>,
}

#[async_trait::async_trait]
impl SessionProbe for ScriptedProbe {
    async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
        self.answer.clone()
    }
}

/// A mock app managing an account service over the scripted probe.
fn app_with_probe(
    answer: Result<ProbeOutcome, ProbeError>,
) -> tauri::AppHandle<tauri::test::MockRuntime> {
    let service = AccountService::with_parts(
        Arc::new(AccountStore::open_in_memory().expect("the store opens")),
        Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher")),
        Arc::new(NoAccountBindings),
        Arc::new(ScriptedProbe { answer }),
    );
    let app = tauri::test::mock_app();
    app.manage(Some(Arc::new(service)));
    app.handle().clone()
}

#[test]
fn ipc_import_crosses_the_boundary_with_its_notes_and_codes() {
    let app = app_with_probe(Ok(ProbeOutcome::Valid));

    // A landing: the outcome DTO carries the card and the parse's notes
    // (the frontend normalizer's contract) — counts and line numbers.
    let mut text = standard_file();
    text.push_str("\nbroken line");
    let outcome =
        tauri::async_runtime::block_on(import_cookies_txt_command(app.clone(), text)).unwrap();
    assert_eq!(outcome.imported, 6);
    assert_eq!(outcome.other_domain, 2);
    assert_eq!(outcome.bad_lines, vec![12]);
    let json = serde_json::to_value(&outcome).unwrap();
    assert_eq!(json["imported"], 6);
    assert_eq!(json["other_domain"], 2);
    assert_eq!(json["bad_lines"], serde_json::json!([12]));
    assert_eq!(json["account"]["status"], "active");

    // The refusals: one stable code per reason, and the line numbers a
    // format refusal names (absent from every other refusal).
    let refusal = |text: &str| {
        tauri::async_runtime::block_on(import_cookies_txt_command(app.clone(), text.to_owned()))
            .expect_err("the import refuses")
    };
    let empty = refusal("");
    assert_eq!(empty.code, "account_cookies_txt_empty");
    assert!(
        serde_json::to_value(empty).unwrap().get("lines").is_none(),
        "no lines on a non-format refusal"
    );

    let format = refusal("Cookie: sessionid=txt-valid; ttwid=t\nnot a cookie line");
    assert_eq!(format.code, "account_cookies_txt_not_netscape");
    assert_eq!(format.lines.as_deref(), Some(&[1usize, 2][..]));
    assert_eq!(
        serde_json::to_value(format).unwrap()["lines"],
        serde_json::json!([1, 2])
    );

    let other = refusal(&line(".example.com", "sessionid", "foreign", LATER));
    assert_eq!(other.code, "account_cookies_txt_no_platform");
    let markers = refusal(&line(".douyin.com", "ttwid", "device", LATER));
    assert_eq!(markers.code, "account_cookies_txt_missing_keys");
    assert!(
        markers.message.contains("sessionid"),
        "the log side names the fields: {}",
        markers.message
    );
}

#[test]
fn ipc_import_maps_the_validation_and_service_refusals() {
    // An invalid session: the stale session's specific refusal.
    let app = app_with_probe(Ok(ProbeOutcome::LoginRequired));
    let error =
        tauri::async_runtime::block_on(import_cookies_txt_command(app.clone(), standard_file()))
            .expect_err("the invalid session refuses");
    assert_eq!(error.code, "account_cookies_txt_invalid");

    // An unverifiable probe.
    let app = app_with_probe(Err(ProbeError::Network("offline".to_owned())));
    let error =
        tauri::async_runtime::block_on(import_cookies_txt_command(app.clone(), standard_file()))
            .expect_err("the unreachable probe refuses");
    assert_eq!(error.code, "account_cookies_txt_unverifiable");

    // The service did not start.
    let app = tauri::test::mock_app();
    app.manage(Option::<Arc<AccountService>>::None);
    let error = tauri::async_runtime::block_on(import_cookies_txt_command(
        app.handle().clone(),
        standard_file(),
    ))
    .expect_err("the degraded startup refuses");
    assert_eq!(error.code, "account_unavailable");

    // The vocabulary the whitelist fixes is what the import retains.
    assert!(COOKIE_WHITELIST.contains(&"sessionid"));
}
