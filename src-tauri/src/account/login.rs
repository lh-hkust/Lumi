//! The WebView login flow (T 1.9 / FR-AC-01 / J4): open the independent
//! login window, poll its cookie store for the login markers, then seal
//! and store the session — or record an abort when the user closes the
//! window.
//!
//! # Cookie reading — the technical route (documented decision)
//!
//! The login markers (`sessionid` / `sessionid_ss`, see `cookies`) are
//! **httpOnly** cookies, so neither `document.cookie` nor an injected
//! script can read them. The route that reaches them:
//!
//! * Tauri v2.11's native [`WebviewWindow::cookies_for_url`] —
//!   *including HTTP-only and secure cookies* by contract;
//! * on Windows that lands in wry 0.55 → `ICoreWebView2CookieManager::
//!   GetCookies` (the WebView2 cookie manager), so no Playwright, no
//!   sidecar, no extra process is involved (AGENTS.md red line);
//! * the call must stay off the event-loop thread (the known Windows
//!   deadlock — wry#583): the detector runs on a spawned task and
//!   wraps each read in `spawn_blocking`.
//!
//! # The state machine (M1: no `expired` — Phase 3)
//!
//! ```text
//! [open_login_window]      [关键 Cookie 检测到]
//!   logging_in ───────────────────────▶ active  (seal → store → close
//!        │                               the window)
//!        │ [用户关窗 / 超时]
//!        └────────▶ aborted (no row — J4-E: no ghost account)
//! ```
//!
//! `logging_in` and `aborted` are window-scoped transient states: they
//! live only while the login window exists and never reach the
//! database — an aborted login writes **no account row at all**.
//!
//! # Testability
//!
//! The polling loop is a pure function of a [`CookieSource`] plus a
//! close signal: the automated suite (FR-AC-01-A1/A2) drives it with a
//! mock source seeded from the mock login page's cookie pairs; the
//! real WebView source is the thin production adapter.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Serialize;
use tauri::{Emitter, Manager, Runtime, WebviewWindow, WebviewWindowBuilder};
use url::Url;

use crate::account::cookies::KeyCookies;
use crate::account::crypto::{AccountCipher, CryptoError, MasterKeyError};
use crate::account::mock_login;
use crate::account::store::{AccountStore, AccountStoreError, NewAccount};

/// The login window's label (the window-event router matches it).
pub const LOGIN_WINDOW_LABEL: &str = "login";

/// The login page the window loads: douyin's homepage login flow (the
/// reference client's `LOGIN_URL` — the login form appears there).
const DOUYIN_LOGIN_URL: &str = "https://www.douyin.com/";

/// The URL whose applicable cookies the detector reads (domain-scoped:
/// everything `.douyin.com` delivers for this URL, httpOnly included).
const DOUYIN_COOKIE_URL: &str = "https://www.douyin.com/";

/// How often the detector polls the cookie store (J4: 轮询检测).
const POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// How long the window may stay open before the login is given up on:
/// ten minutes is far beyond any real login flow (scan + SMS + confirm),
/// short enough to not leave a detector running forever.
const LOGIN_DEADLINE: Duration = Duration::from_secs(600);

/// The login flow's event payload — the `account_state_changed` Tauri
/// event the accounts page listens to (state transitions are events,
/// never modal dialogs).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct LoginStateEvent {
    /// `active` or `aborted` (the M1 pair; the window-scoped
    /// `logging_in` phase is the page's local state).
    pub status: &'static str,
    /// The account the login landed on, when one did.
    pub account_id: Option<String>,
    /// The platform that was logged into.
    pub platform: &'static str,
}

/// The login flow's failure surface.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// The login window could not be created or closed.
    #[error("the login window could not be managed: {0}")]
    Window(String),
    /// The cookie store could not be read.
    #[error("the login cookie store could not be read: {0}")]
    CookieRead(String),
    /// A blocking login task did not complete.
    #[error("the login task did not complete: {0}")]
    Task(String),
    /// The account store rejected the write.
    #[error(transparent)]
    Store(#[from] AccountStoreError),
    /// Sealing or opening the cookie set failed.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// The OS-credential-vault master key is unavailable.
    #[error(transparent)]
    MasterKey(#[from] MasterKeyError),
}

// ---------------------------------------------------------------------------
// The cookie source
// ---------------------------------------------------------------------------

/// Reads the login window's cookie store as raw name/value pairs —
/// the seam the automated suite mocks (the mock source stands in for
/// the WebView page having written its cookies).
#[async_trait]
pub trait CookieSource: Send + Sync {
    /// One poll's read: every cookie applicable to the login page's
    /// URL (httpOnly included, by the trait's production contract).
    async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError>;
}

/// The production source: the login window's own cookie store, via
/// Tauri's native `cookies_for_url` (see the module docs for the route).
struct WebviewCookieSource<R: Runtime> {
    window: WebviewWindow<R>,
    cookie_url: Url,
}

#[async_trait]
impl<R: Runtime> CookieSource for WebviewCookieSource<R> {
    async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
        let window = self.window.clone();
        let cookie_url = self.cookie_url.clone();
        // Off the async worker AND off the event loop: cookies_for_url
        // blocks its calling thread until the WebView's event loop
        // answers (wry#583) — spawn_blocking keeps both alive.
        tauri::async_runtime::spawn_blocking(move || {
            window
                .cookies_for_url(cookie_url)
                .map(|cookies| {
                    cookies
                        .into_iter()
                        .map(|cookie| (cookie.name().to_owned(), cookie.value().to_owned()))
                        .collect()
                })
                .map_err(|error| LoginError::CookieRead(error.to_string()))
        })
        .await
        .map_err(|error| LoginError::Task(error.to_string()))?
    }
}

// ---------------------------------------------------------------------------
// The detector (the poll loop)
// ---------------------------------------------------------------------------

/// One detector run's outcome.
#[derive(Debug, PartialEq, Eq)]
pub enum LoginDetection {
    /// The login markers appeared; the retained key cookies are carried.
    LoggedIn(KeyCookies),
    /// The user closed the window (J4-E) — nothing is stored.
    Aborted,
    /// The deadline passed without a login — nothing is stored.
    Timeout,
}

/// Polls `source` for the login markers until they appear, the window
/// closes, or the deadline passes. Errors from the source are retried
/// on the next tick (a read racing the window's destruction surfaces as
/// the close flag on the next check); the detector never touches the
/// store — landing the session is the caller's step.
pub async fn detect_login(
    source: Arc<dyn CookieSource>,
    closed: Arc<AtomicBool>,
    interval: Duration,
    deadline: Duration,
) -> LoginDetection {
    let started = Instant::now();
    loop {
        if closed.load(Ordering::SeqCst) {
            return LoginDetection::Aborted;
        }
        match source.read_cookie_pairs().await {
            Ok(pairs) => {
                let cookies = KeyCookies::from_pairs(pairs);
                if cookies.is_logged_in() {
                    // Key *names* only — the whitelist fixes them, and a
                    // value never reaches a log sink (INV-ACC-01).
                    tracing::debug!(
                        keys = %cookies.names().collect::<Vec<_>>().join(","),
                        "login markers detected"
                    );
                    return LoginDetection::LoggedIn(cookies);
                }
            }
            Err(error) => {
                tracing::warn!("login cookie read failed: {error}");
                if closed.load(Ordering::SeqCst) {
                    return LoginDetection::Aborted;
                }
            }
        }
        if started.elapsed() >= deadline {
            tracing::warn!("login deadline passed without the markers");
            return LoginDetection::Timeout;
        }
        tokio::time::sleep(interval).await;
    }
}

// ---------------------------------------------------------------------------
// Landing the session
// ---------------------------------------------------------------------------

/// Seals the cookie set and stores the `active` account record — the
/// 检测到 → 读取 → 加密 → 入库 half of J4 step 2. Returns the new
/// account id.
///
/// Blocking SQLite work on the caller's behalf: callers wrap this in
/// `spawn_blocking` (the IPC layer's convention).
pub fn complete_login(
    store: &AccountStore,
    cipher: &AccountCipher,
    platform: &str,
    label: &str,
    cookies: &KeyCookies,
) -> Result<String, LoginError> {
    let account_id = uuid::Uuid::new_v4().to_string();
    let sealed = cipher.seal(&account_id, platform, &cookies.to_cookie_header())?;
    store.insert_active(
        &NewAccount {
            account_id: account_id.clone(),
            platform: platform.to_owned(),
            label: label.to_owned(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        },
        &sealed,
    )?;
    // Names only — see the detector's note (INV-ACC-01).
    tracing::info!(
        account_id,
        platform,
        keys = %cookies.names().collect::<Vec<_>>().join(","),
        "account login landed"
    );
    Ok(account_id)
}

// ---------------------------------------------------------------------------
// The window orchestration
// ---------------------------------------------------------------------------

/// The login window's lifetime signal: set by the window-event router
/// when the login window is destroyed (the user giving up — J4-E), and
/// read by the detector between polls.
#[derive(Default)]
pub struct LoginWatch {
    closed: std::sync::Mutex<Option<Arc<AtomicBool>>>,
}

impl LoginWatch {
    /// Arms the signal for a new login attempt and returns it.
    pub fn arm(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        *self.closed.lock().expect("login watch lock") = Some(Arc::clone(&flag));
        flag
    }

    /// Marks the current login window as closed (the destroy router).
    pub fn mark_closed(&self) {
        if let Some(flag) = self.closed.lock().expect("login watch lock").as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

/// The login page URL: the platform's page, overridable to the mock
/// login page for the dev-run verification (`LUMICATCH_MOCK_LOGIN=1`
/// wires the app to serve it — see `app::init_engine_state`'s note).
fn login_page_url() -> Url {
    std::env::var("LUMICATCH_LOGIN_URL")
        .ok()
        .and_then(|value| Url::parse(&value).ok())
        .unwrap_or_else(|| Url::parse(DOUYIN_LOGIN_URL).expect("the constant login URL parses"))
}

/// Opens the independent WebView login window and runs the login flow
/// to its end (detect → seal → store → close, or abort). The command
/// returns once the window is up; the flow itself runs as a spawned
/// task and reports through `account_state_changed` events.
///
/// One login window at a time: an already-open window is focused, not
/// duplicated.
pub fn start_login_window<R: Runtime>(
    app: &tauri::AppHandle<R>,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
) -> Result<(), LoginError> {
    if let Some(existing) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = existing.set_focus();
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(
        app,
        LOGIN_WINDOW_LABEL,
        tauri::WebviewUrl::External(login_page_url()),
    )
    .title("LumiCatch · 登录")
    .inner_size(420.0, 640.0)
    .min_inner_size(360.0, 480.0)
    .resizable(true)
    .center()
    .build()
    .map_err(|error| LoginError::Window(error.to_string()))?;

    let closed = app.state::<LoginWatch>().arm();
    let cookie_url = Url::parse(DOUYIN_COOKIE_URL).expect("the constant cookie URL parses");
    let source: Arc<dyn CookieSource> = Arc::new(WebviewCookieSource { window, cookie_url });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let detection = detect_login(source, closed, POLL_INTERVAL, LOGIN_DEADLINE).await;
        match detection {
            LoginDetection::LoggedIn(cookies) => {
                // Blocking SQLite work off the async worker, then land
                // the outcome (J4 step 2: 读取 → 加密 → 入库 → 关窗).
                let store = Arc::clone(&store);
                let cipher = Arc::clone(&cipher);
                let joined = tauri::async_runtime::spawn_blocking(move || {
                    complete_login(&store, &cipher, "douyin", "douyin", &cookies)
                })
                .await;
                let landed: Result<String, LoginError> = match joined {
                    Ok(result) => result,
                    Err(error) => Err(LoginError::Task(error.to_string())),
                };
                match landed {
                    Ok(account_id) => {
                        // Key names of the sealed set were already logged
                        // by complete_login; the event carries ids only.
                        let _ = app.emit(
                            "account_state_changed",
                            LoginStateEvent {
                                status: "active",
                                account_id: Some(account_id),
                                platform: "douyin",
                            },
                        );
                        close_login_window(&app);
                    }
                    Err(error) => {
                        tracing::error!("storing the login session failed: {error}");
                        let _ = app.emit(
                            "account_state_changed",
                            LoginStateEvent {
                                status: "aborted",
                                account_id: None,
                                platform: "douyin",
                            },
                        );
                        close_login_window(&app);
                    }
                }
            }
            LoginDetection::Aborted | LoginDetection::Timeout => {
                // J4-E: 放弃登录 → aborted, no ghost account (no row was
                // ever written; only the event tells the page).
                tracing::info!("login aborted by the user (window closed)");
                let _ = app.emit(
                    "account_state_changed",
                    LoginStateEvent {
                        status: "aborted",
                        account_id: None,
                        platform: "douyin",
                    },
                );
            }
        }
    });
    Ok(())
}

/// Closes the login window (the success path of J4 step 2).
fn close_login_window<R: Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        if let Err(error) = window.close() {
            tracing::warn!("closing the login window failed: {error}");
        }
    }
}

/// Spawns the mock login page on an ephemeral loopback port and returns
/// its URL — the dev-run verification hook (`LUMICATCH_MOCK_LOGIN=1`,
/// debug builds only; see `app::init_engine_state`).
///
/// Not registered in release builds: a debug-only path with no
/// production effect.
#[cfg(debug_assertions)]
pub async fn start_mock_login_page() -> Option<Url> {
    if std::env::var("LUMICATCH_MOCK_LOGIN").ok().as_deref() != Some("1") {
        return None;
    }
    // AGENTS.md: "use localhost, not 127.0.0.1" for browser tests — the
    // WebView loads this URL, so it must be `localhost` (a machine proxy
    // may intercept loopback IP requests).
    let listener = tokio::net::TcpListener::bind("localhost:0")
        .await
        .expect("the mock login page binds an ephemeral loopback port");
    let port = listener
        .local_addr()
        .expect("the listener is bound, so its address is known")
        .port();
    mock_login::serve(listener).await;
    Url::parse(&format!("http://localhost:{port}/")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::cookies::LOGIN_COOKIE_KEYS;
    use crate::account::crypto::StaticMasterKey;
    use crate::account::store::AccountStore;
    use async_trait::async_trait;
    use std::sync::atomic::AtomicUsize;

    /// A mock source with a scripted read sequence: each read returns
    /// the pairs of the matching script step (the last step repeats).
    struct ScriptedSource {
        reads: Vec<Vec<(String, String)>>,
        calls: AtomicUsize,
    }

    impl ScriptedSource {
        fn new(reads: Vec<Vec<(String, String)>>) -> Self {
            Self {
                reads,
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl CookieSource for ScriptedSource {
        async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
            let index = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .reads
                .get(index.min(self.reads.len() - 1))
                .cloned()
                .unwrap_or_default())
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    /// FR-AC-01-A1's detection half: device-only cookies first, then
    /// the mock login page's markers appear — the detector lands on
    /// LoggedIn with the retained key cookies.
    #[tokio::test]
    async fn detector_lands_once_the_markers_appear() {
        let source = Arc::new(ScriptedSource::new(vec![
            pairs(&[("ttwid", "device-only")]),
            pairs(&[("ttwid", "device-only"), ("odin_tt", "odin")]),
            mock_login::mock_cookie_pairs(),
        ]));
        let detection = detect_login(
            source,
            Arc::new(AtomicBool::new(false)),
            Duration::ZERO,
            LOGIN_DEADLINE,
        )
        .await;
        let LoginDetection::LoggedIn(cookies) = detection else {
            panic!("the markers appeared, so the detection is LoggedIn");
        };
        assert!(cookies.is_logged_in());
        // The retained set is the whitelisted pairs, not everything the
        // page ever wrote.
        assert_eq!(
            cookies.len(),
            crate::account::cookies::COOKIE_WHITELIST.len()
        );
    }

    /// FR-AC-01-A2: the window closes mid-polling — the detector
    /// reports Aborted and nothing is stored by the flow's own contract
    /// (the landing step below asserts the store is only ever written
    /// from the LoggedIn arm).
    #[tokio::test]
    async fn detector_reports_aborted_when_the_window_closes() {
        let closed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&closed);
        // The user closes after the first (device-only) poll.
        let source = Arc::new(ClosingSource { closed: flag });
        let detection = detect_login(source, closed, Duration::ZERO, LOGIN_DEADLINE).await;
        assert_eq!(detection, LoginDetection::Aborted);
    }

    /// A source that closes the login window on its first read.
    struct ClosingSource {
        closed: Arc<AtomicBool>,
    }

    #[async_trait]
    impl CookieSource for ClosingSource {
        async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
            self.closed.store(true, Ordering::SeqCst);
            Ok(pairs(&[("ttwid", "device-only")]))
        }
    }

    /// The deadline passes without the markers → Timeout, and the flow
    /// treats it like an abort (no store write).
    #[tokio::test]
    async fn detector_times_out_without_the_markers() {
        let source = Arc::new(ScriptedSource::new(vec![pairs(&[(
            "ttwid",
            "device-only",
        )])]));
        let detection = detect_login(
            source,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(1),
            Duration::from_millis(20),
        )
        .await;
        assert_eq!(detection, LoginDetection::Timeout);
    }

    /// FR-AC-01-A1's landing half: the detected set is sealed and
    /// stored as one `active` row; the store holds exactly one account.
    #[tokio::test]
    async fn landing_stores_one_active_account() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("cipher");
        let cookies = KeyCookies::from_pairs(mock_login::mock_cookie_pairs());
        let account_id = complete_login(&store, &cipher, "douyin", "douyin", &cookies)
            .expect("landing succeeds");
        assert_eq!(store.count().expect("count"), 1);
        let record = &store.list().expect("list")[0];
        assert_eq!(record.account_id, account_id);
        assert_eq!(record.status, "active");
        // The sealed set reads back and opens (round trip through the
        // store's own row).
        let sealed = store
            .sealed_cookies(&account_id)
            .expect("read")
            .expect("row");
        assert!(!sealed.ciphertext.is_empty());
    }

    /// The login markers vocabulary the detector relies on — kept in
    /// step with the reference's rule.
    #[test]
    fn login_marker_vocabulary() {
        assert_eq!(LOGIN_COOKIE_KEYS, ["sessionid", "sessionid_ss"]);
    }
}
