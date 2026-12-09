//! FR-AC-02 automated scenarios (T 3.2): the paste-Cookie flow minus
//! the dialog.
//!
//! * **Parse (table-driven)** — every request-header shape an F12 copy
//!   produces: the full `Cookie:` header, bare pairs, multi-line
//!   dumps, CRLF, `=` inside values, duplicates, bad lines; the two
//!   refusals (no pairs, missing login markers — A2's named fields).
//! * **A1** — a legal header over a **valid probe answer** lands one
//!   `active` account through the real sealing path (ciphertext in
//!   the row, never plaintext).
//! * **A2** — the login markers missing: the refusal names the fields
//!   and nothing is stored (the parse refuses before any network or
//!   store touch).
//! * **验证三态** — the real `DouyinSessionProbe` against a loopback
//!   mock endpoint: a 200 web-API body classifies Valid, the
//!   login-required body (the reference's rule) classifies
//!   LoginRequired (refuses, nothing stored), a dropped connection
//!   classifies Network (refuses, nothing stored — an unreachable
//!   platform must not mint a login).
//! * **Request shape** — the probe request carries the pasted Cookie
//!   header plus the web chain's headers (the recorded request reads
//!   back the values the paste supplied).
//! * **N1-style redaction** — the full flow under the app's own
//!   redacting writer: no pasted cookie value ever reaches the log.
//!
//! The in-memory store + the static master key keep the suite off the
//! real database and the real OS credential vault; the loopback
//! endpoint keeps it off the real platform (the endpoint contract is
//! the ASSUMPTION the `account::probe` docs flag — L5 smoke verifies
//! the live route).

use std::io::Write;
use std::sync::{Arc, Mutex};

use lumicatch_lib::account::cookies::{KeyCookies, COOKIE_WHITELIST};
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::paste::{parse_pasted_cookies, paste_login, PasteParseError};
use lumicatch_lib::account::probe::DouyinSessionProbe;
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::SessionStatus;
use lumicatch_lib::utils::redact::RedactingMakeWriter;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// The parse suite (pure, table-driven)
// ---------------------------------------------------------------------------

/// The pasted text each case feeds, the cookie names the parse must
/// retain (in whitelist order), and the lines it must report skipped.
struct ParseCase {
    name: &'static str,
    pasted: &'static str,
    retained: Vec<&'static str>,
    skipped: Vec<usize>,
}

/// The accepted-shape table: every F12 copy variant parses to the
/// same whitelisted set, and bad lines are counted, never fatal.
#[test]
fn the_parse_table_drives_every_request_header_shape() {
    let cases = vec![
        ParseCase {
            name: "the full Cookie: header (one line, semicolon-separated)",
            pasted: "Cookie: sessionid=one; sessionid_ss=two; ttwid=three; odin_tt=four",
            retained: vec!["sessionid", "sessionid_ss", "ttwid", "odin_tt"],
            skipped: vec![],
        },
        ParseCase {
            name: "a lower-case header name with odd spacing",
            pasted: "cookie : sessionid=one; ttwid=two",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "bare pairs without any header name",
            pasted: "sessionid=one; ttwid=two",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "multi-line paste of separate header lines",
            pasted: "Cookie: sessionid=one\nCookie: ttwid=two\nsid_guard=three",
            retained: vec!["sessionid", "sid_guard", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "a whole request-headers dump (the Cookie line among others)",
            pasted: "Accept: text/html\nAccept-Language: zh-CN\nCookie: sessionid=one; ttwid=two\nReferer: https://www.douyin.com/",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![1, 2, 4],
        },
        ParseCase {
            name: "CRLF line endings survive",
            pasted: "Cookie: sessionid=one; ttwid=two\r\nAccept: text/html\r\n",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![2],
        },
        ParseCase {
            name: "'=' inside the value stays whole (base64 padding)",
            pasted: "sessionid=abc==; ttwid=padded=1234=",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "a duplicate name keeps the last value (order by whitelist)",
            pasted: "sessionid=first; sessionid=last; ttwid=two",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "whitespace around names and segments trims away",
            pasted: "  sessionid = one ;  ttwid=two  ",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "non-retained names drop out silently (not bad lines)",
            pasted: "sessionid=one; totally_unknown=junk; s_v_web_id=verify",
            retained: vec!["sessionid", "s_v_web_id"],
            skipped: vec![],
        },
        ParseCase {
            name: "T U.11 — the Argus auxiliary keys are retained (UIFID rides the paste)",
            pasted: "sessionid=one; UIFID=uifid-mock; __ac_signature=sig-mock; __ac_nonce=nonce-mock; UIFID_TEMP=temp-mock",
            retained: vec!["sessionid", "UIFID", "UIFID_TEMP", "__ac_nonce", "__ac_signature"],
            skipped: vec![],
        },
        ParseCase {
            name: "T U.11 — the prefix families are retained (rolling keys ride the paste)",
            pasted: "sessionid=one; __security_mc_2bf0=mc; bd_ticket_guard_1703=guard; _bd_ticket_crypt_9d2c=crypt",
            retained: vec!["sessionid", "__security_mc_2bf0", "bd_ticket_guard_1703", "_bd_ticket_crypt_9d2c"],
            skipped: vec![],
        },
        ParseCase {
            name: "an empty segment (trailing semicolon) is skipped",
            pasted: "sessionid=one; ttwid=two;;",
            retained: vec!["sessionid", "ttwid"],
            skipped: vec![],
        },
        ParseCase {
            name: "'=value' (empty name) is not a pair — a bad line",
            pasted: "sessionid=one\n=broken",
            retained: vec!["sessionid"],
            skipped: vec![2],
        },
    ];
    for case in cases {
        let parsed = parse_pasted_cookies(case.pasted)
            .unwrap_or_else(|error| panic!("{}: the parse refused: {error:?}", case.name));
        let names: Vec<&str> = parsed.cookies.names().collect();
        assert_eq!(names, case.retained, "{}: retained names", case.name);
        assert_eq!(
            parsed.skipped_lines, case.skipped,
            "{}: skipped lines",
            case.name
        );
        assert!(
            parsed.cookies.is_logged_in(),
            "{}: the markers survived",
            case.name
        );
    }
}

/// The parse refusals: empty, no pairs, and the missing login markers
/// (A2 — the refusal names both fields; any one non-empty marker
/// suffices, so it fires only when both are absent).
#[test]
fn the_parse_refusals_carry_specific_reasons() {
    // Empty / whitespace-only.
    assert_eq!(parse_pasted_cookies(""), Err(PasteParseError::Empty));
    assert_eq!(
        parse_pasted_cookies("  \n \t "),
        Err(PasteParseError::Empty)
    );
    // No parseable pair.
    assert_eq!(
        parse_pasted_cookies("https://www.douyin.com/"),
        Err(PasteParseError::NoPairs)
    );
    // Missing markers: the names list is exactly the login keys.
    assert_eq!(
        parse_pasted_cookies("ttwid=device; odin_tt=odin; msToken=short; UIFID=uifid-only"),
        Err(PasteParseError::MissingLoginKeys {
            missing: vec!["sessionid", "sessionid_ss"],
        })
    );
    // T U.11 — the auxiliary keys are NOT login markers: a paste
    // carrying only UIFID (no sessionid family) still refuses (the
    // required-key rule is untouched by the retention expansion).
    assert_eq!(
        parse_pasted_cookies("UIFID=uifid; __ac_signature=sig; ttwid=device"),
        Err(PasteParseError::MissingLoginKeys {
            missing: vec!["sessionid", "sessionid_ss"],
        })
    );
    // An empty-value marker is an absent marker (A2 fires).
    assert_eq!(
        parse_pasted_cookies("sessionid=; ttwid=device"),
        Err(PasteParseError::MissingLoginKeys {
            missing: vec!["sessionid", "sessionid_ss"],
        })
    );
    // Any ONE non-empty marker suffices — no refusal.
    assert!(parse_pasted_cookies("sessionid_ss=only-marker").is_ok());
    // The error text names the fields (A2's 提示缺失字段名 — field
    // names only, never values).
    let refusal = parse_pasted_cookies("ttwid=device").expect_err("refused");
    let text = refusal.to_string();
    assert!(text.contains("sessionid"), "the refusal names the fields");
    assert!(
        text.contains("sessionid_ss"),
        "the refusal names both fields"
    );
}

// ---------------------------------------------------------------------------
// The loopback probe endpoint (a hand-rolled recording server)
// ---------------------------------------------------------------------------

/// One recorded probe request (the headers the probe sent).
#[derive(Clone)]
struct RecordedProbe {
    path: String,
    cookie: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
}

/// Serves the probe endpoint: classifies by the pasted session id the
/// request carries (the scripted three states), recording every
/// request. `sessionid=valid-mock` answers the web API's 200 OK body,
/// `sessionid=stale-mock` answers the login-required body (the
/// reference's rule: status_code 2483 / 请先登录), `sessionid=broken-mock`
/// drops the connection (network failure).
async fn serve_probe(listener: TcpListener, requests: Arc<Mutex<Vec<RecordedProbe>>>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let requests = Arc::clone(&requests);
        tokio::spawn(async move {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 2048];
            // Read until the end of the head (GET has no body): append
            // first, then check — the terminator may already be in the
            // first chunk.
            loop {
                let read = match stream.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(_) => break,
                };
                raw.extend_from_slice(&chunk[..read]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") || raw.len() > 64 * 1024 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&raw);
            let mut lines = text.split("\r\n");
            let request_line = lines.next().unwrap_or_default();
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut cookie = None;
            let mut user_agent = None;
            let mut referer = None;
            for line in lines {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                let value = value.trim();
                if name.trim().eq_ignore_ascii_case("cookie") {
                    cookie = Some(value.to_owned());
                } else if name.trim().eq_ignore_ascii_case("user-agent") {
                    user_agent = Some(value.to_owned());
                } else if name.trim().eq_ignore_ascii_case("referer") {
                    referer = Some(value.to_owned());
                }
            }
            // Classify by the carried session id (before the recording
            // takes ownership of the parsed header values).
            let carried = cookie.clone().unwrap_or_default();
            let body = if carried.contains("sessionid=valid-mock") {
                r#"{"status_code": 0, "user_info": {"uid": "1"}}"#.to_owned()
            } else if carried.contains("sessionid=stale-mock") {
                r#"{"status_code": 2483, "status_msg": "请先登录"}"#.to_owned()
            } else {
                // Unknown sessions answer valid (the classification
                // under test is the body's, not the id's).
                r#"{"status_code": 0}"#.to_owned()
            }
            .into_bytes();
            requests.lock().expect("probe log").push(RecordedProbe {
                path,
                cookie,
                user_agent,
                referer,
            });
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.shutdown().await;
        });
    }
}

/// A server that accepts and immediately drops the connection — the
/// network-failure injection.
async fn serve_dead(listener: TcpListener) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        // Read enough to consume the request, then drop without a
        // response (a reset the client reads as a transport failure).
        let mut chunk = [0u8; 2048];
        let _ = stream.read(&mut chunk).await;
        drop(stream);
    }
}

/// The parse fixtures the probe flow pastes.
fn valid_paste() -> String {
    format!(
        "Cookie: sessionid=valid-mock; sessionid_ss=valid-ss; ttwid=paste-ttwid; {}",
        COOKIE_WHITELIST
            .iter()
            .filter(|name| **name != "sessionid" && **name != "sessionid_ss" && **name != "ttwid")
            .map(|name| format!("{name}=paste-{name}"))
            .collect::<Vec<_>>()
            .join("; ")
    )
}

/// The harness: an in-memory store + cipher, and the probe pointed at
/// the given loopback endpoint.
struct PasteHarness {
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    probe: Arc<DouyinSessionProbe>,
}

impl PasteHarness {
    fn with_endpoint(url: &str) -> Self {
        let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let endpoint = url::Url::parse(url).expect("the loopback endpoint parses");
        let probe = Arc::new(DouyinSessionProbe::with_endpoint(endpoint));
        Self {
            store,
            cipher,
            probe,
        }
    }

    async fn paste(
        &self,
        text: &str,
    ) -> Result<lumicatch_lib::account::PasteLoginOutcome, lumicatch_lib::account::PasteLoginError>
    {
        paste_login(
            Arc::clone(&self.store),
            Arc::clone(&self.cipher),
            Arc::clone(&self.probe) as Arc<dyn lumicatch_lib::account::SessionProbe>,
            text,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// FR-AC-02-A1 / A2 / the validation three states
// ---------------------------------------------------------------------------

/// A1 [自动]: a legal header over a valid probe answer → parse →
/// 验证 → 加密入库, one `active` row, ciphertext only.
#[tokio::test]
async fn fr_ac_02_a1_a_legal_header_lands_active_with_ciphertext() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let server = serve_probe(listener, Arc::clone(&requests));
    tokio::spawn(server);
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));

    let outcome = harness
        .paste(&valid_paste())
        .await
        .expect("the paste lands");
    assert_eq!(outcome.account.platform, "douyin");
    assert_eq!(harness.store.count().expect("count"), 1);
    let rows = harness.store.list().expect("list");
    assert_eq!(rows[0].status, SessionStatus::Active);
    assert_eq!(rows[0].account_id, outcome.account.account_id);

    // Cookie 密文落库: the raw ciphertext carries none of the pasted
    // values, and the round trip opens only in memory.
    let sealed = harness
        .store
        .sealed_cookies(&outcome.account.account_id)
        .expect("the row reads")
        .expect("the row exists");
    let ciphertext = String::from_utf8_lossy(&sealed.ciphertext);
    for value in ["valid-mock", "valid-ss", "paste-ttwid", "paste-odin_tt"] {
        assert!(
            !ciphertext.contains(value),
            "the ciphertext must not carry {value}"
        );
    }
    let opened = harness
        .cipher
        .open(&outcome.account.account_id, "douyin", &sealed)
        .expect("the sealed set opens in memory");
    assert!(opened.starts_with("sessionid=valid-mock"));
    assert!(opened.contains("ttwid=paste-ttwid"));

    // The probe request carried the pasted Cookie header plus the web
    // chain's headers (the request the platform would see).
    let recorded = requests.lock().expect("probe log").clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].path, "/probe");
    assert!(recorded[0]
        .cookie
        .as_deref()
        .unwrap_or_default()
        .contains("sessionid=valid-mock"));
    assert!(recorded[0]
        .cookie
        .as_deref()
        .unwrap_or_default()
        .contains("ttwid=paste-ttwid"));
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

/// A2 [自动]: the login markers missing → the refusal names the
/// fields, the store stays empty, and **no probe request was sent**
/// (the parse refuses before any network touch).
#[tokio::test]
async fn fr_ac_02_a2_missing_fields_refuse_before_any_request() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(serve_probe(listener, Arc::clone(&requests)));
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));

    let refusal = harness
        .paste("ttwid=device-only; odin_tt=odin")
        .await
        .expect_err("the missing markers refuse");
    assert!(matches!(
        refusal,
        lumicatch_lib::account::PasteLoginError::Parse(PasteParseError::MissingLoginKeys {
            missing: _
        })
    ));
    assert_eq!(harness.store.count().expect("count"), 0, "nothing stored");
    assert!(
        requests.lock().expect("probe log").is_empty(),
        "the refusal fired before the probe"
    );
}

/// 验证三态 [自动]: the same paste text over three probe answers —
/// valid lands, login-required refuses with the specific reason
/// (nothing stored), a dropped connection refuses as unverifiable
/// (nothing stored: an unreachable platform must not mint a login).
#[tokio::test]
async fn the_probe_three_states_land_refuse_or_refuse() {
    // Valid: lands (A1 above pins the full landing; this arm pins the
    // classification triad side by side).
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    tokio::spawn(serve_probe(listener, Arc::new(Mutex::new(Vec::new()))));
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));
    assert!(harness.paste(&valid_paste()).await.is_ok());

    // Login-required: the stale session refuses, nothing stored.
    let stale = "Cookie: sessionid=stale-mock; ttwid=paste-ttwid".to_owned();
    let refusal = harness
        .paste(&stale)
        .await
        .expect_err("the stale session refuses");
    assert!(matches!(
        refusal,
        lumicatch_lib::account::PasteLoginError::InvalidSession
    ));
    assert_eq!(
        harness.store.count().expect("count"),
        1,
        "only the valid landing"
    );

    // Network failure: the dropped connection refuses as unverifiable.
    let dead = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the dead probe binds");
    let dead_addr = dead.local_addr().expect("the dead address");
    tokio::spawn(serve_dead(dead));
    let harness = PasteHarness::with_endpoint(&format!("http://{dead_addr}/probe"));
    let refusal = harness
        .paste(&valid_paste())
        .await
        .expect_err("the unreachable probe refuses");
    assert!(matches!(
        refusal,
        lumicatch_lib::account::PasteLoginError::Unverifiable(_)
    ));
    assert_eq!(harness.store.count().expect("count"), 0, "nothing stored");
}

/// U11-A2 — the auxiliary keys ride a REAL landing: a paste carrying
/// UIFID/prefix-family cookies over a valid probe answer lands, and the
/// sealed set opens with the auxiliary keys intact (they now survive
/// the retention filter into the store — T4's gate vocabulary), while
/// the required-key refusal (no sessionid) still fires before the
/// probe for a UIFID-only paste.
#[tokio::test]
async fn u11_auxiliary_keys_ride_a_real_landing() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(serve_probe(listener, Arc::clone(&requests)));
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));

    // The auxiliary-key paste: login markers plus the Argus gate's
    // own cookie vocabulary (exact + prefix families).
    let pasted = "Cookie: sessionid=valid-mock; ttwid=paste-ttwid; UIFID=uifid-mock; \
                  __ac_signature=sig-mock; __security_mc_2bf0=mc-mock; bd_ticket_guard_1703=guard-mock";
    let outcome = harness
        .paste(pasted)
        .await
        .expect("the auxiliary-key paste lands");
    assert_eq!(harness.store.count().expect("count"), 1);

    // The sealed set opens with the auxiliary keys intact — the store
    // now carries the gate vocabulary (retention, not login, rule).
    let sealed = harness
        .store
        .sealed_cookies(&outcome.account.account_id)
        .expect("the row reads")
        .expect("the row exists");
    let opened = harness
        .cipher
        .open(&outcome.account.account_id, "douyin", &sealed)
        .expect("the sealed set opens in memory");
    for pair in [
        "UIFID=uifid-mock",
        "__ac_signature=sig-mock",
        "__security_mc_2bf0=mc-mock",
        "bd_ticket_guard_1703=guard-mock",
    ] {
        assert!(opened.contains(pair), "the opened header must carry {pair}");
    }
    // The probe request carried the auxiliary keys too (the platform
    // would see the full gate vocabulary).
    let recorded = requests.lock().expect("probe log").clone();
    assert_eq!(recorded.len(), 1);
    assert!(
        recorded[0]
            .cookie
            .as_deref()
            .unwrap_or_default()
            .contains("UIFID=uifid-mock"),
        "the probe request carries the UIFID"
    );

    // The required-key rule is untouched: a UIFID-only paste (no
    // sessionid family) still refuses BEFORE the probe, nothing stored
    // beyond the first landing.
    let refusal = harness
        .paste("UIFID=uifid-only; __ac_signature=sig; ttwid=device")
        .await
        .expect_err("the UIFID-only paste refuses");
    assert!(matches!(
        refusal,
        lumicatch_lib::account::PasteLoginError::Parse(PasteParseError::MissingLoginKeys {
            missing: _
        })
    ));
    assert_eq!(harness.store.count().expect("count"), 1, "no second row");
    assert_eq!(
        requests.lock().expect("probe log").len(),
        1,
        "the refusal fired before the probe"
    );
}

/// A non-200 answer classifies unverifiable (never "invalid"): the
/// endpoint contract drifting must not delete a login.
#[tokio::test]
async fn a_non_200_probe_answer_is_unverifiable_not_invalid() {
    // A server answering 503.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the 503 probe binds");
    let addr = listener.local_addr().expect("the address");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut chunk = [0u8; 1024];
            let _ = stream.read(&mut chunk).await;
            let _ = stream
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            let _ = stream.shutdown().await;
        }
    });
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));
    let refusal = harness
        .paste(&valid_paste())
        .await
        .expect_err("the non-200 answer refuses");
    assert!(matches!(
        refusal,
        lumicatch_lib::account::PasteLoginError::Unverifiable(
            lumicatch_lib::account::ProbeError::Unverifiable { status: 503, .. }
        )
    ));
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
        self.0.lock().expect("the sink lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The paste flow under the app's own redacting writer: no pasted
/// cookie value reaches the log — through the landing (which logs key
/// names only), the probe (which logs the verdict only), and a bad
/// line's report (which logs line numbers only). A deliberately
/// dangerous leak through the same filter comes out `[REDACTED]`
/// (the safety net itself).
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — the account_login suite's
/// discipline (the callsite-interest cache is process-wide)
#[tokio::test]
async fn the_paste_flow_never_logs_cookie_values() {
    // The tracing callsite-interest cache is process-wide; hold the
    // serialization lock across the capturing window (the
    // account_login suite's discipline).
    static SERIALIZE: Mutex<()> = Mutex::new(());
    let _serial = SERIALIZE.lock().expect("the serialization lock");

    let sink = SharedBuffer::new();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(RedactingMakeWriter::new(sink.clone()))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the probe binds");
    let addr = listener.local_addr().expect("the address");
    tokio::spawn(serve_probe(listener, Arc::new(Mutex::new(Vec::new()))));
    let harness = PasteHarness::with_endpoint(&format!("http://{addr}/probe"));

    // A landing WITH bad lines (both log paths fire) and a refusal
    // (the missing-keys path logs nothing about values).
    let landed = harness
        .paste("Accept: text/html\nCookie: sessionid=valid-mock; ttwid=paste-ttwid")
        .await
        .expect("the paste lands");
    assert_eq!(landed.skipped_lines, 1);
    let refusal = harness
        .paste("ttwid=device-only")
        .await
        .expect_err("the refusal path also logs");
    let _ = refusal.to_string();

    // The safety net: a deliberately dangerous leak through the same
    // filter — the net the flow must never need, proven working. The
    // field name is the realistic one (a `cookie=` field), so the
    // greedy pass consumes the whole value.
    let cookies = KeyCookies::from_pairs([("sessionid".to_owned(), "valid-mock".to_owned())]);
    tracing::warn!(cookie = %cookies.to_cookie_header(), "a deliberate leak through the redact filter");

    let log_text = sink.text();
    // (a) none of the pasted values appear.
    for value in ["valid-mock", "paste-ttwid", "valid-ss"] {
        assert!(!log_text.contains(value), "the log must not carry {value}");
    }
    // (b) no `name=value` shape survived.
    for pattern in ["sessionid=", "ttwid=", "sessionid_ss="] {
        assert!(
            !log_text.contains(pattern),
            "the log must not carry a {pattern}… shape"
        );
    }
    // (c) the deliberate leak came out redacted — the net works.
    assert!(
        log_text.contains("[REDACTED]"),
        "the deliberate leak must be redacted"
    );
}
