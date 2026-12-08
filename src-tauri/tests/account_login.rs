//! FR-AC-01 automated scenarios (T 1.9): the WebView login flow minus
//! the GUI.
//!
//! * **A1** — the mock login page writes the key cookies over loopback
//!   HTTP; the pairs it actually delivered on the wire drive the real
//!   detector (轮询检测 → 读取) and the real landing
//!   (`complete_login`: 加密 → 入库, `active`). The window half of the
//!   flow (关窗) is the flow's own code path — covered by the dev run's
//!   real-WebView walk (`LUMICATCH_MOCK_LOGIN=1`) recorded in the
//!   evidence table.
//! * **A2** — the window closes mid-polling: the detector reports
//!   `Aborted` and the store keeps **zero** rows (无幽灵账号 — nothing
//!   is ever written from the aborted arm).
//! * **N1** — the full flow under a capturing subscriber built from the
//!   app's own redacting writer: the captured log carries no cookie
//!   plaintext (every mock value scanned, plus the `name=value` shapes),
//!   and a deliberately dangerous `Cookie:` line through the same
//!   filter comes out `[REDACTED]` (redact 过滤链路 — the safety net
//!   itself).
//!
//! The in-memory store + the static master key keep the suite off the
//! real database and the real OS credential vault (vault access from a
//! test would pollute machine state; the vault provider stays thin and
//! is verified by the dev run).

// In release test builds (cargo test --release) debug_assertions is OFF,
// so mock_login (which is #[cfg(debug_assertions)]) does not exist. The
// mock-login tests below are gated with #[cfg(debug_assertions)], and the
// helper items they use become dead code in release — this allow keeps
// clippy clean without masking issues in debug builds.
#![cfg_attr(not(debug_assertions), allow(unused_imports, dead_code))]

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::{
    complete_login, detect_login, CookieSource, LoginDetection, LoginError, POLL_TIMEOUT,
};
#[cfg(debug_assertions)]
use lumicatch_lib::account::mock_login;
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::utils::redact::RedactingMakeWriter;

// ---------------------------------------------------------------------------
// Serialization
// ---------------------------------------------------------------------------

/// Serializes this binary's tests.
///
/// `tracing`'s callsite-interest cache is process-wide: a thread whose
/// default dispatch is the no-op (every test that runs the login flow
/// without a capturing subscriber) can cache the landing callsite as
/// never for the whole process, and a capturing subscriber on another
/// thread then silently drops its events (observed: the parallel run
/// loses `complete_login`'s INFO line, the serial run never does). The
/// lock keeps the capturing test's subscriber window free of competing
/// no-op flows — the same guarantee `--test-threads=1` gives.
static SERIALIZE: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// The wire-side mock page fetch (what the WebView cookie store would hold)
// ---------------------------------------------------------------------------

/// Fetches the mock login page over raw loopback HTTP and parses its
/// `Set-Cookie` headers into pairs — the proof the page writes the key
/// cookies on the wire, and the exact pairs the detector source then
/// serves (what the WebView's cookie store would hold after loading it).
async fn fetch_page_cookie_pairs(addr: &str) -> Vec<(String, String)> {
    let mut stream = TcpStream::connect(addr)
        .await
        .expect("the mock page answers");
    stream
        .write_all(
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .expect("the GET is written");
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .expect("the response arrives");
    let text = String::from_utf8_lossy(&raw);
    text.lines()
        .filter(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
        .filter_map(|line| {
            let value = line.split_once(':')?.1.trim();
            let (name, rest) = value.split_once('=')?;
            Some((
                name.trim().to_owned(),
                rest.split(';').next()?.trim().to_owned(),
            ))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The mock sources
// ---------------------------------------------------------------------------

/// A source holding fixed pairs (what the WebView cookie store holds
/// after the mock page loaded).
struct PageSource {
    pairs: Vec<(String, String)>,
}

#[async_trait]
impl CookieSource for PageSource {
    async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
        Ok(self.pairs.clone())
    }
}

/// A source that never sees the login markers and whose second read
/// races the user closing the window (the close flag is set inside the
/// read, exactly where the destroy event would land between polls).
struct AbandoningSource {
    closed: Arc<AtomicBool>,
    calls: AtomicUsize,
}

#[async_trait]
impl CookieSource for AbandoningSource {
    async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) >= 1 {
            self.closed.store(true, Ordering::SeqCst);
        }
        Ok(vec![
            ("ttwid".to_owned(), "mock-ttwid-value".to_owned()),
            ("passport_csrf_token".to_owned(), "mock-csrf".to_owned()),
        ])
    }
}

// ---------------------------------------------------------------------------
// FR-AC-01-A1
// ---------------------------------------------------------------------------

/// A1 [自动]: the mock login page writes the key cookies → the
/// detector detects → the session is sealed and stored → `active`,
/// with ciphertext (never plaintext) in the row.
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — see SERIALIZE's docs
#[cfg(debug_assertions)]
#[tokio::test]
async fn fr_ac_01_a1_mock_page_login_lands_active() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    // The mock login page on an ephemeral loopback port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock page binds");
    let addr = mock_login::serve(listener).await;

    // The wire proof: the page's response carries the key cookies.
    let pairs = fetch_page_cookie_pairs(&addr.to_string()).await;
    assert!(
        pairs.len() >= 2,
        "the page writes more than one key cookie: {pairs:?}"
    );
    let page_cookies = KeyCookies::from_pairs(pairs.clone());
    assert!(
        page_cookies.is_logged_in(),
        "the page's cookies alone mark a login"
    );

    // 轮询检测: the detector over the pairs the page delivered (what
    // the WebView's cookie store holds after loading it).
    let detection = detect_login(
        Arc::new(PageSource { pairs }),
        Arc::new(AtomicBool::new(false)),
        Duration::ZERO,
        Duration::from_secs(60),
        POLL_TIMEOUT,
    )
    .await;
    let LoginDetection::LoggedIn(cookies) = detection else {
        panic!("the markers appeared, so the detection lands on LoggedIn");
    };
    assert!(cookies.is_logged_in());

    // 读取 → 加密 → 入库 → active.
    let store = AccountStore::open_in_memory().expect("the store opens");
    let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
    let account_id =
        complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("the session lands");

    let rows = store.list().expect("the rows list");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].status,
        lumicatch_lib::account::SessionStatus::Active,
        "the stored state is active"
    );
    assert_eq!(rows[0].platform, "douyin");

    // Cookie 密文落库: the row's raw ciphertext bytes contain none of
    // the cookie values, and the round trip opens only in memory.
    let sealed = store
        .sealed_cookies(&account_id)
        .expect("the row reads")
        .expect("the row exists");
    let cipher_text = String::from_utf8_lossy(&sealed.ciphertext);
    for (name, value) in mock_login::mock_cookie_pairs() {
        assert!(
            !cipher_text.contains(&value),
            "the ciphertext must not carry {name}'s value"
        );
    }
    let opened = cipher
        .open(&account_id, "douyin", &sealed)
        .expect("the sealed set opens in memory");
    assert!(opened.starts_with("sessionid=mock-sessionid-value"));
    assert!(opened.contains("ttwid=mock-ttwid-value"));
}

// ---------------------------------------------------------------------------
// FR-AC-01-A2
// ---------------------------------------------------------------------------

/// A2 [自动]: the user closes the window mid-polling → the detection
/// is `Aborted` and the store holds zero rows (无幽灵账号).
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — see SERIALIZE's docs
#[tokio::test]
async fn fr_ac_01_a2_closing_the_window_aborts_without_a_ghost_account() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    let store = AccountStore::open_in_memory().expect("the store opens");
    let closed = Arc::new(AtomicBool::new(false));
    let detection = detect_login(
        Arc::new(AbandoningSource {
            closed: Arc::clone(&closed),
            calls: AtomicUsize::new(0),
        }),
        closed,
        Duration::ZERO,
        Duration::from_secs(60),
        POLL_TIMEOUT,
    )
    .await;
    assert_eq!(detection, LoginDetection::Aborted);
    // The aborted arm never wrote a row — no ghost account.
    assert_eq!(
        store.count().expect("the count reads"),
        0,
        "an abandoned login leaves no account row"
    );
}

// ---------------------------------------------------------------------------
// FR-AC-01-N1
// ---------------------------------------------------------------------------

/// A shared sink the test reads its captured log back through.
#[derive(Clone)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Vec::new())))
    }

    /// The captured log text.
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

/// N1 [自动] (INV-ACC-01): the full flow's log output — captured
/// through the app's own redacting writer — carries no cookie
/// plaintext, and the redact net itself turns a deliberately leaked
/// `Cookie:` line into `[REDACTED]`.
#[allow(clippy::await_holding_lock)] // the serialization guard is
/// held across the test body on purpose — see SERIALIZE's docs
#[cfg(debug_assertions)]
#[tokio::test]
async fn fr_ac_01_n1_logs_never_carry_cookie_plaintext() {
    let _serial = SERIALIZE.lock().expect("the serialization lock");
    // The capturing subscriber over the app's own redacting writer —
    // the same sink chain app/logging installs.
    let sink = SharedBuffer::new();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(RedactingMakeWriter::new(sink.clone()))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // The full flow under the capturing sink: detect → land, logging
    // through every path the flow logs on (detector + landing).
    let pairs = mock_login::mock_cookie_pairs();
    let detection = detect_login(
        Arc::new(PageSource { pairs }),
        Arc::new(AtomicBool::new(false)),
        Duration::ZERO,
        Duration::from_secs(60),
        POLL_TIMEOUT,
    )
    .await;
    let LoginDetection::LoggedIn(cookies) = detection else {
        panic!("the flow must reach its landing to log its landing path");
    };
    let store = AccountStore::open_in_memory().expect("the store opens");
    let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
    complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("the session lands");

    // The redact net: a deliberately dangerous line through the same
    // filter — the safety net the flow must never need, proven working
    // because the flow's own discipline is invisible to a log scan.
    tracing::warn!(
        cookie = %cookies.to_cookie_header(),
        "a deliberate leak through the redact filter"
    );

    let log_text = sink.text();
    // (a) every mock cookie value is absent.
    for (name, value) in mock_login::mock_cookie_pairs() {
        assert!(
            !log_text.contains(&value),
            "the log must not carry {name}'s value"
        );
    }
    // (b) no `name=value` cookie shape survived (the key names may
    // appear bare — the whitelist fixes them — but never with a value).
    for pattern in ["sessionid=", "sessionid_ss=", "ttwid=", "sid_guard="] {
        assert!(
            !log_text.contains(pattern),
            "the log must not carry a {pattern}… shape"
        );
    }
    // (c) the deliberate leak came out redacted — the net works.
    assert!(
        log_text.contains("[REDACTED]"),
        "the deliberate Cookie: line must be redacted"
    );
    // (d) the flow's own landing line is present (the scan is over a
    // live log, not an empty one).
    assert!(log_text.contains("account login landed"));
}
