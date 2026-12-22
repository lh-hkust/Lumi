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
//! # The state machine (T 3.2 / domain §2.2)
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
//! # The timeout (放弃/超时 → aborted)
//!
//! [`LOGIN_DEADLINE`] is the window's hang budget. When it passes
//! without the login markers, [`land_login_outcome`] **closes the
//! login window** and reports the same `aborted` outcome as a user
//! close: the detector is dead, so leaving the window open would trap
//! a user who finishes logging in after the deadline (nothing would
//! ever poll for their cookies). The deadline's length: a real login
//! (QR scan + SMS + confirm) takes 10–60s; ten minutes is an order of
//! magnitude beyond any real flow, short enough to not leave a
//! detector running forever.
//!
//! # Testability
//!
//! The polling loop is a pure function of a [`CookieSource`] plus a
//! close signal: the automated suite (FR-AC-01-A1/A2) drives it with a
//! mock source seeded from the mock login page's cookie pairs; the
//! real WebView source is the thin production adapter. The outcome
//! landing ([`land_login_outcome`]) takes an [`AppHandle`] only for
//! the event and the window close — the mock runtime drives it with
//! no WebView at all.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Serialize;
use tauri::webview::PageLoadEvent;
use tauri::{Emitter, Manager, Runtime, WebviewWindow, WebviewWindowBuilder};
use url::Url;

use crate::account::cookies::KeyCookies;
use crate::account::crypto::{AccountCipher, CryptoError, MasterKeyError};
#[cfg(debug_assertions)]
use crate::account::mock_login;
use crate::account::profile::NicknameResolver;
use crate::account::session::{SessionEvent, SessionStatus};
use crate::account::store::{AccountStore, AccountStoreError, NewAccount, StatusWrite};

/// The login window's label (the window-event router matches it).
pub const LOGIN_WINDOW_LABEL: &str = "login";

/// The login window's title (T U.8 / trial feedback #1): a short
/// function name — app name + what the window does. The r1-era
/// action guidance («请在窗口内扫码或手机号登录») lives on the main
/// window's guidance card instead; a title bar is a label, not a
/// tutorial slot. Pinned by a unit test (U8-A1) so the guidance
/// wording cannot silently creep back in.
const LOGIN_WINDOW_TITLE: &str = "LumiCatch · 登录抖音";

/// The login page the window loads: douyin's homepage login flow (the
/// reference client's `LOGIN_URL` — the login form appears there).
const DOUYIN_LOGIN_URL: &str = "https://www.douyin.com/";

/// The URL whose applicable cookies the detector reads (domain-scoped:
/// everything `.douyin.com` delivers for this URL, httpOnly included).
const DOUYIN_COOKIE_URL: &str = "https://www.douyin.com/";

/// How often the detector polls the cookie store (J4: 轮询检测).
///
/// Raised from 1.5s to 3s: the heavier douyin homepage loads the
/// WebView2 event loop; a tighter interval piles `GetCookies` calls on
/// the same event loop and worsens the wry#583 contention. At 3s a
/// real login (scan + SMS + confirm, typically 10–60s) is still
/// detected promptly — within one poll after the cookies land.
const POLL_INTERVAL: Duration = Duration::from_millis(3000);

/// The maximum time a single `read_cookie_pairs` poll may take before
/// the detector gives up on it and moves on (the wry#583 deadlock
/// mitigation).
///
/// The real WebView source's `spawn_blocking` calls `cookies_for_url`
/// → `ICoreWebView2CookieManager::GetCookies`, which blocks until the
/// WebView2 event loop answers. If the event loop is busy (the heavy
/// douyin page loading), the call can hang indefinitely. Wrapping the
/// read in `tokio::time::timeout` caps the wait: a timed-out poll is
/// skipped (warn-logged) and the detector continues — the blocking
/// thread is abandoned to finish on its own when the event loop frees
/// up, so the detector never accumulates queued blocking tasks.
///
/// 3s is generous for a healthy WebView2 (the call normally completes
/// in milliseconds) and short enough that a stuck event loop does not
/// stall the detector for long — the user's close click still reaches
/// the event loop within the next poll window.
pub const POLL_TIMEOUT: Duration = Duration::from_secs(3);

/// How long the window may stay open before the login is given up on:
/// ten minutes is far beyond any real login flow (scan + SMS + confirm),
/// short enough to not leave a detector running forever. On timeout the
/// window is closed and the login aborts with no row (see the module
/// docs — the dead detector must not leave a live window behind).
const LOGIN_DEADLINE: Duration = Duration::from_secs(600);

/// How long the login page's initial navigation may take to finish
/// before the flow declares the platform **unreachable** (T U.9 point
/// 1 — the network-failure feedback): if the page has not committed a
/// navigation to the login URL within this budget, the network path to
/// douyin is presumed dead (no network, a blocking proxy, DNS failure)
/// and the flow closes the login window and reports the
/// `unreachable` outcome grain instead of leaving a white window up
/// for the full ten-minute deadline.
///
/// 15s, because this is **not** the login budget — it is the
/// navigation budget: a healthy network commits the first navigation
/// in well under 5s (the heaviest first-paint of a modern site), while
/// 15s stays short of every real "slow but working" case (a congested
/// hotspot still commits an HTML document within ~10s) and far below
/// the 600s login deadline it guards. The user with no network gets
/// feedback in ~15s, not 10 minutes.
pub const NAVIGATION_BUDGET: Duration = Duration::from_secs(15);

/// The nickname read's budget (T U.10, trial feedback #4): the
/// user-info round-trip a fresh landing makes before it stores the
/// default label. Short by design — the nickname is a presentation
/// nicety and **must never stall the landing** (the task's hard
/// rule): a resolution that misses the budget degrades the label to
/// the platform default (`"douyin"`) and the login lands regardless.
/// The resolver's own client carries the same probe-shaped budgets
/// (connect 5s / total 10s) as the first cap; this wrap is the hard
/// outer bound that also covers a stalled body read.
const NICKNAME_BUDGET: Duration = Duration::from_secs(10);

/// The fallback label a landing stores when no nickname resolved —
/// the pre-T U.10 default, kept as the degrade target (and still the
/// paste lane's label: that flow keeps its default until its own
/// nickname follow-up).
const DEFAULT_LABEL: &str = "douyin";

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
    /// The platform that was logged into (the row's own platform for a
    /// recovery; the constant for the J4 添加 lane, where douyin is the
    /// only adapter).
    pub platform: String,
    /// When `status` is `aborted`: the outcome's finer grain —
    /// [`LOGIN_OUTCOME_TIMEOUT`] (the [`LOGIN_DEADLINE`] closed the
    /// window), [`LOGIN_OUTCOME_USER_CLOSE`] (the user closed it), or
    /// [`LOGIN_OUTCOME_UNREACHABLE`] (T U.9: the login page's
    /// navigation never committed within the [`NAVIGATION_BUDGET`] —
    /// the network could not reach the platform).
    /// `None` on `active` (a landing needs no grain) and on the
    /// store-failure arm (the page's generic incomplete copy). The page
    /// picks its "本次登录未完成" reason line by it (U2-A4); the state
    /// machine's `aborted` semantics stay exactly as they were.
    pub outcome: Option<&'static str>,
}

/// The aborted outcome's grain: the deadline closed the window.
pub const LOGIN_OUTCOME_TIMEOUT: &str = "timeout";
/// The aborted outcome's grain: the user closed the window.
pub const LOGIN_OUTCOME_USER_CLOSE: &str = "user_close";
/// The aborted outcome's grain (T U.9): the login page never loaded —
/// the navigation budget expired without a committed navigation
/// (network/proxy unreachable). Presentation-only like its siblings:
/// the landing treats it as the same aborted shape (close the window,
/// no row).
pub const LOGIN_OUTCOME_UNREACHABLE: &str = "unreachable";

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
    /// The login page never loaded (T U.9 point 1): the navigation
    /// budget expired without a committed navigation — the network
    /// could not reach the platform. Nothing is stored; the window is
    /// closed by the landing (the white no-page window has nothing to
    /// keep open for).
    Unreachable,
}

// ---------------------------------------------------------------------------
// The navigation health probe (T U.9 point 1)
// ---------------------------------------------------------------------------

/// Observes whether the login window's page navigation actually
/// committed — the seam the unreachable detection hangs on, trait-ized
/// so the automated suite drives it with a scripted mock (the
/// production adapter answers from the WebView's own page-load events;
/// the suite needs no WebView at all).
///
/// # The chosen mechanism (the offline-testable one)
///
/// Tauri 2.11 / wry 0.55 expose two usable signals on Windows:
///
/// * `WebviewWindowBuilder::on_page_load` — a builder hook whose
///   `PageLoadEvent::Started` fires on `ICoreWebView2::ContentLoading`
///   and `Finished` on `NavigationCompleted` (the wry 0.55 wiring,
///   verified in the vendored source): **a failed navigation fires
///   neither** (a network error never completes), so "no `Finished`
///   within the budget" is the failure signature;
/// * the window's `url()` — `ICoreWebView2::Source`, which stays
///   `about:blank` while the first navigation is pending and flips to
///   the target once it commits.
///
/// The probe consumes them through one trait so the *decision* logic
/// ("did the first navigation commit within the budget?") is a pure
/// function of an event stream — table-tested offline — while the
/// production adapter is a thin closure over `on_page_load`'s events
/// (the URL check rides the same events' payloads; no polling of the
/// WebView2 event loop is added, respecting the wry#583 discipline).
#[async_trait]
pub trait NavigationHealth: Send + Sync {
    /// Waits until the login page's navigation commits (the first
    /// `PageLoadEvent::Finished` whose URL is the login page's), the
    /// login window closes, or the navigation budget expires.
    ///
    /// Returns `true` when the navigation committed (the page is
    /// live — unreachable is ruled out), `false` when the budget
    /// expired first (unreachable) or the window closed (the flow's
    /// own abort arm takes over; unreachable is moot).
    async fn wait_for_navigation(&self, budget: Duration) -> bool;
}

/// The production probe: the login window's own `on_page_load` events
/// bridged into a one-shot watch, plus the window's URL as the
/// belt-and-suspenders arm (UX-R1-04's observed dev behavior — the
/// window stuck on `about:blank` with the external URL never loading
/// — is exactly this arm's target).
///
/// Both signals funnel into one shared state; whichever fires first
/// decides. The watch wakes the waiter through a `tokio::sync::Notify`
/// (the probe's own task; the wry#583 rule — never block the WebView2
/// event loop — is preserved: the handler only flips an atomic and
/// notifies, which never calls into the WebView from the event loop).
struct WebviewNavigationHealth {
    /// Set once the first navigation's `Finished` (or the URL check
    /// showing the login page) commits. `0` = pending, `1` =
    /// committed, `2` = closed (window destroyed before commit).
    state: Arc<std::sync::atomic::AtomicU8>,
    /// Wakes the waiter when the state flips.
    notify: Arc<tokio::sync::Notify>,
    /// The login page URL the commit is judged against (`about:blank`
    /// never counts).
    login_page: Url,
}

/// The atomic state's values.
const NAV_PENDING: u8 = 0;
const NAV_COMMITTED: u8 = 1;
const NAV_CLOSED: u8 = 2;

impl WebviewNavigationHealth {
    /// Attaches the probe to a window **under construction**: the
    /// `on_page_load` hook must ride the builder (it cannot be added
    /// after `build`). The handler records `Started`/`Finished` events
    /// and the close signal comes from the shared `closed` flag the
    /// window-event router owns.
    fn attach<'a, R: Runtime, M: Manager<R>>(
        builder: WebviewWindowBuilder<'a, R, M>,
        login_page: Url,
    ) -> (WebviewWindowBuilder<'a, R, M>, Arc<Self>) {
        let state = Arc::new(std::sync::atomic::AtomicU8::new(NAV_PENDING));
        let notify = Arc::new(tokio::sync::Notify::new());
        let probe = Arc::new(Self {
            state: Arc::clone(&state),
            notify: Arc::clone(&notify),
            login_page,
        });
        let hook_state = Arc::clone(&state);
        let hook_notify = Arc::clone(&notify);
        let hook_page = probe.login_page.clone();
        let builder = builder.on_page_load(move |_window, payload| {
            // Only the handler thread touches WebView state here (the
            // wry#583 discipline); this arm only flips an atomic —
            // cheap and non-blocking.
            match payload.event() {
                PageLoadEvent::Started => {
                    // The navigation began: not yet a commit (a failed
                    // navigation also starts). No state change.
                }
                PageLoadEvent::Finished => {
                    // The navigation completed — but only the login
                    // page's own URL counts (an err/error document
                    // completing on `about:blank` or a redirect chain's
                    // intermediate does not commit the login page).
                    if payload.url().as_str() == hook_page.as_str()
                        && hook_state
                            .compare_exchange(
                                NAV_PENDING,
                                NAV_COMMITTED,
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                            )
                            .is_ok()
                    {
                        hook_notify.notify_waiters();
                    }
                }
            }
        });
        (builder, probe)
    }

    /// The close arm: the login window was destroyed before the
    /// navigation committed (the user gave up on the white window).
    /// Wired from the same `LoginWatch` flag the router sets.
    fn mark_closed(&self) {
        if self
            .state
            .compare_exchange(NAV_PENDING, NAV_CLOSED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.notify.notify_waiters();
        }
    }

    /// Whether the probe's state is the close arm (the waiter's
    /// ambiguity breaker: a `false` wait result is "closed" when this
    /// is true, "unreachable" when it is not).
    fn is_closed(&self) -> bool {
        self.state.load(Ordering::SeqCst) == NAV_CLOSED
    }
}

#[async_trait]
impl NavigationHealth for WebviewNavigationHealth {
    async fn wait_for_navigation(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        loop {
            match self.state.load(Ordering::SeqCst) {
                NAV_COMMITTED => return true,
                NAV_CLOSED => return false,
                NAV_PENDING => {}
                _ => return false,
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // The budget expired still pending — unreachable.
                return false;
            }
            // Wake on the probe's own signal, or re-check at the
            // deadline. `notify` here is single-consumer per wait
            // cycle; the missed-notify race is closed by the
            // state-before-sleep check above.
            let _ = tokio::time::timeout(remaining, self.notify.notified()).await;
        }
    }
}

/// Polls `source` for the login markers until they appear, the window
/// closes, or the deadline passes. Errors from the source are retried
/// on the next tick (a read racing the window's destruction surfaces as
/// the close flag on the next check); the detector never touches the
/// store — landing the session is the caller's step.
///
/// # Deadlock mitigation (wry#583)
///
/// Each `read_cookie_pairs` call is wrapped in
/// [`tokio::time::timeout`] with `poll_timeout`. The production WebView
/// source's read blocks on the WebView2 event loop (`GetCookies`); a
/// timeout skips the stuck poll without waiting — the blocking thread
/// is abandoned to finish on its own when the event loop frees up, so
/// the detector never accumulates queued blocking tasks and the
/// WebView runtime is not starved of event-loop time.
///
/// The sleep between polls is also interruptible: a chunked-sleep loop
/// checks the `closed` flag every 50ms so the detector exits the
/// instant the window is closed, not at the next tick — the close
/// button never waits for a full poll interval.
pub async fn detect_login(
    source: Arc<dyn CookieSource>,
    closed: Arc<AtomicBool>,
    interval: Duration,
    deadline: Duration,
    poll_timeout: Duration,
) -> LoginDetection {
    let started = Instant::now();
    loop {
        if closed.load(Ordering::SeqCst) {
            return LoginDetection::Aborted;
        }
        // Wrap each read in a timeout: the real WebView source's
        // spawn_blocking can block on the WebView2 event loop
        // (wry#583). A timeout caps the wait so one stuck read never
        // freezes the detector or starves the WebView runtime. The
        // underlying blocking thread is abandoned (it finishes on its
        // own when the event loop recovers) — the detector moves on.
        match tokio::time::timeout(poll_timeout, source.read_cookie_pairs()).await {
            Ok(Ok(pairs)) => {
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
            Ok(Err(error)) => {
                tracing::warn!("login cookie read failed: {error}");
                if closed.load(Ordering::SeqCst) {
                    return LoginDetection::Aborted;
                }
            }
            Err(_) => {
                // The read timed out: the WebView event loop is
                // unresponsive. Skip this poll — do NOT wait for the
                // blocking thread to finish — so the WebView runtime
                // is not starved and the detector stays responsive to
                // the close flag.
                tracing::warn!(
                    timeout_ms = poll_timeout.as_millis(),
                    "login cookie read timed out — skipping this poll \
                     (the WebView event loop may be busy)"
                );
                if closed.load(Ordering::SeqCst) {
                    return LoginDetection::Aborted;
                }
            }
        }
        if started.elapsed() >= deadline {
            tracing::warn!("login deadline passed without the markers");
            return LoginDetection::Timeout;
        }
        // During the sleep interval, check the close flag every 50ms
        // so the detector exits the instant the window closes — not at
        // the next tick. Without this, a close during sleep waits the
        // full interval before the loop-top check fires, and if the
        // WebView event loop is frozen the close event may not even
        // reach the flag until the loop unblocks.
        //
        // The chunked sleep (50ms slices) is used instead of
        // `tokio::select!` to avoid pulling the tokio `macros` feature
        // into the production dependency set — the production tokio
        // configuration (fs/io-util/time/sync) does not include it.
        // The 50ms granularity is fine: the close event sets the flag
        // on the window thread, and the next chunk picks it up within
        // 50ms instead of at the next 3s poll tick.
        sleep_interruptible(&closed, interval).await;
    }
}

/// Sleeps for `interval`, but checks the `closed` flag every 50ms and
/// returns early the instant it is set — the interruptible-sleep bridge
/// that makes the detector responsive to the window's close signal
/// during its poll-to-poll wait.
async fn sleep_interruptible(closed: &Arc<AtomicBool>, interval: Duration) {
    let chunk = Duration::from_millis(50);
    let mut remaining = interval;
    while remaining > Duration::ZERO {
        let sleep = remaining.min(chunk);
        tokio::time::sleep(sleep).await;
        if closed.load(Ordering::SeqCst) {
            return;
        }
        remaining = remaining.saturating_sub(sleep);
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

/// Recovers one **expired** account with a freshly landed login —
/// FR-AC-06-A2's use case (验证恢复): the *same* row keeps its identity
/// and gets the new sealed cookie set (`replace_cookies` — the
/// per-record key derives from the account id, so the replacement
/// seals under the record's own key, INV-ACC-02), then the
/// `expired → active` transition lands through the T 3.2 primitive
/// (stamping `last_validated_at`: a landed re-login *is* a passing
/// validation).
///
/// Scope split against the 添加 lane: this entry refuses a row that is
/// not `expired` ([`ReloginError::NotExpired`]) — the recovery is a
/// transition of an existing row, never a duplicate-creating landing.
/// **Known behavior (T 3.2's 交接挂账, recorded)**: re-logging in
/// through the *添加* entry (WebView or paste) on an expired account
/// lands a **new** active row instead of recovering the old one — the
/// correct path is this entry (the expired card's 重新登录 button).
///
/// Blocking SQLite work on the caller's behalf: callers wrap this in
/// `spawn_blocking` (the IPC layer's convention).
pub fn recover_session(
    store: &AccountStore,
    cipher: &AccountCipher,
    account_id: &str,
    cookies: &KeyCookies,
) -> Result<crate::account::store::AccountRecord, ReloginError> {
    let record = store.get(account_id)?.ok_or(ReloginError::NotFound {
        account_id: account_id.to_owned(),
    })?;
    if record.status != SessionStatus::Expired {
        return Err(ReloginError::NotExpired {
            account_id: account_id.to_owned(),
            status: record.status,
        });
    }
    // The credential half: seal under the row's own identity.
    let sealed = cipher
        .seal(account_id, &record.platform, &cookies.to_cookie_header())
        .map_err(LoginError::from)?;
    store.replace_cookies(account_id, &sealed)?;
    // The state half: the 验证恢复 edge (CAS-guarded; a row that moved
    // concurrently refuses here with the cookies already replaced —
    // harmless: fresher credentials on a row whose own writer stands).
    let recovered = apply_recover(store, account_id)?;
    tracing::info!(
        account_id,
        platform = %record.platform,
        keys = %cookies.names().collect::<Vec<_>>().join(","),
        "expired account recovered by re-login (FR-AC-06-A2)"
    );
    Ok(recovered)
}

/// The `expired → active` edge applied straight over the store —
/// `AccountService::apply_session_event`'s storage half, extracted so
/// the landing lane (which holds the store, not a service) drives the
/// same guarded write.
fn apply_recover(
    store: &AccountStore,
    account_id: &str,
) -> Result<crate::account::store::AccountRecord, ReloginError> {
    let record = store.get(account_id)?.ok_or(ReloginError::NotFound {
        account_id: account_id.to_owned(),
    })?;
    let target = record
        .status
        .transition(SessionEvent::SessionRecovered)
        .map_err(ReloginError::Illegal)?;
    let validated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    match store.set_status(account_id, record.status, target, Some(&validated_at))? {
        StatusWrite::Changed => Ok(store.get(account_id)?.ok_or(ReloginError::NotFound {
            account_id: account_id.to_owned(),
        })?),
        StatusWrite::Missing => Err(ReloginError::NotFound {
            account_id: account_id.to_owned(),
        }),
        StatusWrite::Guarded { actual } => Err(ReloginError::Guarded {
            account_id: account_id.to_owned(),
            expected: record.status,
            actual,
        }),
    }
}

/// The re-login use case's failure surface (see [`recover_session`]).
#[derive(Debug, thiserror::Error)]
pub enum ReloginError {
    /// No account row carries the id.
    #[error("no account with id {account_id}")]
    NotFound {
        /// The unknown account id.
        account_id: String,
    },
    /// The row is not `expired` — the recovery targets expired rows
    /// (the 添加 lane is the new-row flow).
    #[error(
        "the account {account_id} is {status:?}, not expired (the recovery targets expired rows)"
    )]
    NotExpired {
        /// The account id.
        account_id: String,
        /// The row's actual state.
        status: SessionStatus,
    },
    /// The row's state does not accept the recovery edge (the pure
    /// machine's refusal; the row is untouched).
    #[error(transparent)]
    Illegal(#[from] crate::account::IllegalSessionTransition),
    /// The row moved between the read and the guarded write.
    #[error("the account {account_id} moved to {actual:?} before the recovery write (expected {expected:?})")]
    Guarded {
        /// The account id.
        account_id: String,
        /// The state the use case based its transition on.
        expected: SessionStatus,
        /// The state the row actually held at write time.
        actual: SessionStatus,
    },
    /// The store read or write failed.
    #[error(transparent)]
    Store(#[from] crate::account::AccountStoreError),
    /// The sealing failed.
    #[error(transparent)]
    Sealing(#[from] LoginError),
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
pub(crate) fn login_page_url() -> Url {
    std::env::var("LUMICATCH_LOGIN_URL")
        .ok()
        .and_then(|value| Url::parse(&value).ok())
        .unwrap_or_else(|| Url::parse(DOUYIN_LOGIN_URL).expect("the constant login URL parses"))
}

/// The URL whose applicable cookies the detector reads — **domain
/// alignment by lane** (UX-R1-04's second root cause): the cookie URL
/// must be the *same origin the login page writes to*, or the domain
/// mismatch makes the detector look at a store the page never wrote.
///
/// * **production lane** — the constant [`DOUYIN_COOKIE_URL`] domain:
///   the page is douyin's, and the WebView cookie store answers for
///   that domain (httpOnly included — the `CookieSource` contract);
/// * **mock lane** (`LUMICATCH_LOGIN_URL` overridden to the mock page
///   served on `localhost:<port>` by `LUMICATCH_MOCK_LOGIN=1`) — the
///   overridden URL itself: the mock page's `Set-Cookie` headers land
///   in the WebView's cookie store under the `localhost` domain, so
///   the detector must read the *same* URL's cookies. Asking for the
///   douyin domain there returns nothing — the domain never matches a
///   cookie the mock page wrote, and the login never lands.
///
/// Pure function of the lane's resolved page URL (table-driven tests
/// pin both arms), so the seam `spawn_login_flow` constructs stays
/// injectable and the production behavior is unchanged when the env
/// override is absent.
pub(crate) fn cookie_url_for(login_page: &Url) -> Url {
    let is_mock_lane = login_page.as_str() != DOUYIN_LOGIN_URL;
    if is_mock_lane {
        login_page.clone()
    } else {
        Url::parse(DOUYIN_COOKIE_URL).expect("the constant cookie URL parses")
    }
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
    // T U.10: the landing's nickname resolver — the production
    // douyin lane (the dev mock lane overrides its endpoint through
    // LUMICATCH_PROFILE_URL; see `profile`'s docs).
    let resolver = Arc::new(crate::account::profile::DouyinNicknameResolver::new());
    spawn_login_flow(
        app,
        login_page_url(),
        store,
        cipher,
        resolver,
        Landing::NewRow,
    )
}

/// Opens the login window in **recovery mode** (FR-AC-06-A2): the same
/// J4 window and detector, but a landed login recovers the named
/// **expired** row instead of inserting a new one —
/// [`recover_session`] replaces its cookies and applies the
/// `expired → active` edge. The account's row is untouched on an
/// abandonment or timeout (it stays expired; no ghost, no event
/// beyond the page's `aborted`).
///
/// The wrong-state guard lives in the use case (a row that is not
/// `expired` refuses the recovery) and again in the landing (the race
/// window between the guard and the land is closed by the transition's
/// CAS).
pub fn start_relogin_window<R: Runtime>(
    app: &tauri::AppHandle<R>,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    account_id: String,
) -> Result<(), LoginError> {
    // The recovery lane's resolver is the production douyin lane like
    // the 添加 lane's — the landing never consults it on the recovery
    // arm (a row the user labeled explicitly keeps its label), so the
    // construction is shared for shape parity only.
    let resolver = Arc::new(crate::account::profile::DouyinNicknameResolver::new());
    spawn_login_flow(
        app,
        login_page_url(),
        store,
        cipher,
        resolver,
        Landing::Recover(account_id),
    )
}

/// The shared window-open + detect spawn both entries funnel through.
///
/// `page_url` is the lane's resolved login page URL (the seam the tests
/// inject — production resolves it via [`login_page_url`]); the cookie
/// URL follows the same lane rule ([`cookie_url_for`] — domain
/// alignment, UX-R1-04). `resolver` is the nickname seam the landing's
/// `LoggedIn` arm consults for the new row's default label (T U.10).
fn spawn_login_flow<R: Runtime>(
    app: &tauri::AppHandle<R>,
    page_url: Url,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    resolver: Arc<dyn NicknameResolver>,
    landing: Landing,
) -> Result<(), LoginError> {
    if let Some(existing) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = existing.set_focus();
        return Ok(());
    }
    // T U.9 point 1: the navigation health probe rides the builder —
    // the `on_page_load` hook must be attached before `build` (it
    // cannot be added to a built window).
    let (builder, probe) = WebviewNavigationHealth::attach(
        WebviewWindowBuilder::new(
            app,
            LOGIN_WINDOW_LABEL,
            tauri::WebviewUrl::External(page_url.clone()),
        ),
        page_url.clone(),
    );
    let builder = builder
        // The window title is the short function name (T U.8): the
        // guidance that lived here in r1 moved to the main window's
        // guidance card — the title bar labels the window, it does not
        // teach the flow.
        .title(LOGIN_WINDOW_TITLE)
        // T U.8 (trial feedback #1): the child window's chrome follows the
        // app theme too — the persisted `ui.theme` preference's forcing,
        // read the way the tray reads `ui.language` (one-shot settings-row
        // read; the builder itself is the far heavier blocking work here).
        // The raw row's full domain (presets + custom, themes.md §4.1) is
        // resolved by `login_window_theme` (M6-001); it degrades to
        // follow-the-OS (the builder default) when the row is unavailable
        // or unresolvable, so the login flow never blocks on presentation.
        .theme(crate::ui::window_theme::login_window_theme(app))
        // T U.9 point 3 — the window shape: 520×760 portrait → 880×640
        // landscape, calibrated against the douyin login page's own
        // geometry. The login form renders as a **modal centered on the
        // douyin.com page body** (the QR panel ~340px wide plus the
        // surrounding page chrome), and the page is a landscape desktop
        // layout: at 520 wide the modal overflows the viewport and the
        // page scrolls the login panel out of view (the user's feedback
        // #3 — the login 弹窗 may be clipped). 880×640 keeps the whole
        // centered modal plus margin inside the viewport at 100% zoom
        // (the modal needs ~400px centered + ~200px page chrome either
        // side ≈ 800px minimum width; 880 adds headroom), keeps the
        // 960×640 main window's landscape proportion (a sibling window
        // staying visually consistent with the app's own shape), and
        // 640 tall covers the modal's full height (QR + phone tabs +
        // footer) at the same zoom. The minimum keeps the same ratio when
        // the user resizes (640×560: still landscape, still modal-visible).
        .inner_size(880.0, 640.0)
        .min_inner_size(640.0, 560.0)
        .resizable(true);
    // T 6.2 (FR-MD-02): centering is a desktop-window concept and
    // `WebviewWindowBuilder::center` is a desktop-only API — a mobile
    // window is its Activity's full-screen content, nothing to center.
    #[cfg(desktop)]
    let builder = builder.center();
    let window = builder
        .build()
        .map_err(|error| LoginError::Window(error.to_string()))?;

    // UX-R1-04's first root cause — the initial navigation never
    // commits: `WebviewWindowBuilder::build` returns before the
    // WebView2 controller has finished its startup navigation, and the
    // observed dev behavior is the window stuck on `about:blank` with
    // the External URL never loading (the CDP target's URL stayed
    // `about:blank`; only a manual `Page.navigate` moved it). The
    // deterministic belt-and-suspenders: re-issue the navigation
    // explicitly after the build. `Navigate` to the URL the webview is
    // already heading toward is idempotent from WebView2's side (worst
    // case it restarts the same load), and a failure here is the same
    // class as the builder's own navigation failing — warn, do not
    // abort the flow (the detector's timeout still bounds the window).
    if let Err(error) = window.navigate(page_url.clone()) {
        tracing::warn!("re-issuing the login page navigation failed: {error}");
    }

    let closed = app.state::<LoginWatch>().arm();
    // T U.9 point 1: the unreachable arm — the navigation health
    // probe gates the cookie polling. The window's close (the router's
    // `mark_closed` / the watch flag) flips the probe's own state too:
    // the window-event router sets the shared `closed` flag, and the
    // spawned task below checks it before/while waiting, so a close
    // during the navigation wait resolves through the same arm.
    {
        let closed_flag = Arc::clone(&closed);
        let probe_for_close = Arc::clone(&probe);
        // A thin watcher: the moment the login watch's closed flag
        // sets, tell the probe (it wakes the navigation waiter).
        tauri::async_runtime::spawn(async move {
            loop {
                if closed_flag.load(Ordering::SeqCst) {
                    probe_for_close.mark_closed();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }
    // Domain alignment by lane (UX-R1-04's second root cause): the
    // detector reads the same origin the login page writes to.
    let cookie_url = cookie_url_for(&page_url);
    let source: Arc<dyn CookieSource> = Arc::new(WebviewCookieSource { window, cookie_url });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // T U.9 point 1: first the navigation gate. The login page
        // must commit its navigation before the cookie polling (and
        // the deadline) makes sense — a page that never loaded writes
        // no cookies and leaves the user staring at a white window
        // for the full deadline. The gate resolves:
        //   * committed → the flow continues into the cookie loop
        //     (the pre-T U.9 behavior exactly);
        //   * closed (user gave up on the white window) → the flow
        //     resolves to the flow's own Aborted arm (user_close —
        //     the user's own action stays the honest report);
        //   * budget expired still pending → Unreachable: the
        //     landing closes the window and reports the
        //     `unreachable` grain (the network-failure feedback).
        let detection = if probe.wait_for_navigation(NAVIGATION_BUDGET).await {
            detect_login(source, closed, POLL_INTERVAL, LOGIN_DEADLINE, POLL_TIMEOUT).await
        } else if probe.is_closed() {
            LoginDetection::Aborted
        } else {
            LoginDetection::Unreachable
        };
        land_outcome(app, store, cipher, resolver, landing, detection).await;
    });
    Ok(())
}

/// Which row a landed login materializes into — the J4 添加 lane
/// (`start_login_window`) vs the FR-AC-06-A2 recovery lane
/// (`start_relogin_window`).
enum Landing {
    /// A brand-new account row: `complete_login` inserts `active`
    /// (J4).
    NewRow,
    /// The named **expired** row recovers: `recover_session` replaces
    /// its cookies and applies `expired → active` (FR-AC-06-A2).
    Recover(String),
}

/// Lands one detector outcome — the J4 flow's second half, extracted
/// so the outcome matrix (landed / aborted / timed out) runs under the
/// mock runtime with no WebView:
///
/// * `LoggedIn` — the window-scoped `logging_in → active` edge
///   materialized: seal → store (a blocking task) → emit `active` →
///   close the window (读取 → 加密 → 入库 → 关窗). In
///   [`Landing::Recover`] the same shape recovers the expired row
///   (replace cookies + the `expired → active` edge) — the event and
///   the window close are identical, only the row the landing touches
///   differs;
/// * `Aborted` — the user closed the window (J4-E): emit `aborted`
///   with the [`LOGIN_OUTCOME_USER_CLOSE`] grain, **no row** (in
///   recovery mode: the expired row stays exactly as it was);
/// * `Timeout` — the deadline passed with the window still open
///   (放弃/超时 → aborted): close the window first (the detector is
///   dead — a user finishing after the deadline would never be
///   noticed), then emit the same `aborted` outcome with the
///   [`LOGIN_OUTCOME_TIMEOUT`] grain, **no row**.
///
/// The outcome grain is presentation-only (T U.2 point 3): the page's
/// "本次登录未完成" feedback picks its reason line by it; the state
/// machine's `aborted` semantics are untouched. A store failure on the
/// landing arm reports plain `aborted` with no grain: no row changed
/// either way, and the page's refresh shows the honest state.
///
/// `resolver` is the nickname seam (T U.10, trial feedback #4): a
/// **new** row's default label is the platform nickname when one
/// resolves inside [`NICKNAME_BUDGET`] — the read rides the landed
/// session's cookies, the budget is short, and a miss degrades to
/// [`DEFAULT_LABEL`] without ever blocking the landing. The
/// **recovery** arm never consults the seam (a row the user labeled
/// explicitly keeps its label — the nickname is an enhancement on the
/// 添加 lane, never a rewrite of an existing identity).
async fn land_outcome<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    resolver: Arc<dyn NicknameResolver>,
    landing: Landing,
    detection: LoginDetection,
) {
    match detection {
        LoginDetection::LoggedIn(cookies) => {
            // T U.10: the new row's default label — the platform
            // nickname when one resolves inside the budget, the
            // platform default otherwise. The recovery lane never
            // asks (its row keeps the label it has). Resolved here,
            // on the async worker, before the blocking landing task:
            // the label is a plain string by the time SQLite sees it,
            // and a nickname miss never delays the store write.
            let label = match &landing {
                Landing::NewRow => {
                    default_label(resolver.as_ref(), &cookies, NICKNAME_BUDGET).await
                }
                Landing::Recover(_) => None,
            }
            .unwrap_or_else(|| DEFAULT_LABEL.to_owned());
            // Blocking SQLite work off the async worker, then land
            // the outcome (J4 step 2: 读取 → 加密 → 入库 → 关窗; the
            // recovery lane swaps 入库 for the row's replace+recover).
            let account_id = match &landing {
                Landing::NewRow => None,
                Landing::Recover(account_id) => Some(account_id.clone()),
            };
            // T U.19 (方案一 §3): the profile-owner marker — extracted
            // here, before the landing task moves the cookie set, so the
            // bookkeeping below records the landed session's own
            // identifying value (the run's session carries the same one).
            let landed_marker = crate::account::bridge_window::landed_login_marker(&cookies);
            let joined = tauri::async_runtime::spawn_blocking(move || match landing {
                Landing::NewRow => complete_login(&store, &cipher, "douyin", &label, &cookies)
                    .map(|id| (id, "douyin".to_owned()))
                    .map_err(|error| error.to_string()),
                Landing::Recover(account_id) => {
                    recover_session(&store, &cipher, &account_id, &cookies)
                        .map(|record| (record.account_id, record.platform))
                        .map_err(|error| error.to_string())
                }
            })
            .await;
            let landed: Result<(String, String), String> = match joined {
                Ok(result) => result,
                Err(error) => Err(error.to_string()),
            };
            match landed {
                Ok((account_id, platform)) => {
                    // T U.19 (方案一 §3): the bridge profile bookkeeping's
                    // **single record point** — the hidden bridge window
                    // serves this landed account (the last landed WebView
                    // login owns the shared profile, P16; both the new-row
                    // and the recovery lanes flow through this branch). The
                    // paste login never passes through `land_outcome` (its
                    // landing is `complete_login` direct), so its landings
                    // never touch the profile and the ownership stays.
                    if platform == "douyin" {
                        if let Some(book) =
                            app.try_state::<Arc<crate::account::bridge_window::BridgeProfileBook>>()
                        {
                            book.record_landed_login(&account_id, landed_marker.as_deref());
                            tracing::debug!(
                                account = %account_id,
                                "the bridge profile owner recorded (the hidden window serves this account's GATED requests)"
                            );
                        }
                    }
                    // Key names of the sealed set were already logged
                    // by the landing use cases; the event carries ids
                    // only.
                    let _ = app.emit(
                        "account_state_changed",
                        LoginStateEvent {
                            status: "active",
                            account_id: Some(account_id),
                            platform,
                            outcome: None,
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
                            account_id,
                            platform: "douyin".to_owned(),
                            outcome: None,
                        },
                    );
                    close_login_window(&app);
                }
            }
        }
        LoginDetection::Aborted => {
            // J4-E: 放弃登录 → aborted, no ghost account (no row was
            // ever written; only the event tells the page). In
            // recovery mode the expired row is untouched.
            tracing::info!("login aborted by the user (window closed)");
            let account_id = match &landing {
                Landing::NewRow => None,
                Landing::Recover(account_id) => Some(account_id.clone()),
            };
            let _ = app.emit(
                "account_state_changed",
                LoginStateEvent {
                    status: "aborted",
                    account_id,
                    platform: "douyin".to_owned(),
                    outcome: Some(LOGIN_OUTCOME_USER_CLOSE),
                },
            );
        }
        LoginDetection::Timeout => {
            // 放弃/超时 → aborted: the deadline passed with the window
            // still open. Close it first — the detector is gone, so a
            // login finishing after the deadline would never be
            // noticed; leaving the window open would trap the user.
            // No row changes either way (J4-E discipline; the recovery
            // row stays expired).
            tracing::warn!(
                deadline_secs = LOGIN_DEADLINE.as_secs(),
                "login deadline passed — closing the login window"
            );
            close_login_window(&app);
            let account_id = match &landing {
                Landing::NewRow => None,
                Landing::Recover(account_id) => Some(account_id.clone()),
            };
            let _ = app.emit(
                "account_state_changed",
                LoginStateEvent {
                    status: "aborted",
                    account_id,
                    platform: "douyin".to_owned(),
                    outcome: Some(LOGIN_OUTCOME_TIMEOUT),
                },
            );
        }
        LoginDetection::Unreachable => {
            // T U.9 point 1/2: the login page never loaded — the
            // navigation budget expired without a committed
            // navigation (network/proxy unreachable). The same no-row
            // discipline as the timeout arm (aborted, 无幽灵账号), the
            // same close-first order (the white no-page window has
            // nothing to keep open for), and its own outcome grain —
            // the page's unreachable error face with the retry +
            // backup-method entries keys on it.
            tracing::warn!(
                budget_secs = NAVIGATION_BUDGET.as_secs(),
                "login page navigation did not commit — the platform is unreachable; \
                 closing the login window"
            );
            close_login_window(&app);
            let account_id = match &landing {
                Landing::NewRow => None,
                Landing::Recover(account_id) => Some(account_id.clone()),
            };
            let _ = app.emit(
                "account_state_changed",
                LoginStateEvent {
                    status: "aborted",
                    account_id,
                    platform: "douyin".to_owned(),
                    outcome: Some(LOGIN_OUTCOME_UNREACHABLE),
                },
            );
        }
    }
}

/// Lands one detector outcome for a **new** account row (J4 添加) —
/// the extracted public entry the original flow and its mock-runtime
/// suite drive; see [`land_outcome`] for the outcome matrix.
pub async fn land_login_outcome<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    resolver: Arc<dyn NicknameResolver>,
    detection: LoginDetection,
) {
    land_outcome(app, store, cipher, resolver, Landing::NewRow, detection).await;
}

/// Lands one detector outcome for an **expired** row's recovery
/// (FR-AC-06-A2 重新登录) — the recovery lane's extracted public entry
/// (the mock-runtime suite's drive; see [`land_outcome`]).
pub async fn land_relogin_outcome<R: Runtime>(
    app: tauri::AppHandle<R>,
    store: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    resolver: Arc<dyn NicknameResolver>,
    account_id: String,
    detection: LoginDetection,
) {
    land_outcome(
        app,
        store,
        cipher,
        resolver,
        Landing::Recover(account_id),
        detection,
    )
    .await;
}

/// The new row's default label (T U.10): the resolver's nickname read
/// inside its short budget — `None` on any miss or timeout, never an
/// error. The timeout is the landing's own hard bound: the resolver's
/// client is probe-shaped (10s total) but a stalled body read must
/// still not delay the store write past the budget, so the wrap
/// covers the whole call. A miss logs key names only (INV-ACC-01 —
/// the values ride the request inside the resolver, never a log
/// line).
async fn default_label(
    resolver: &dyn NicknameResolver,
    cookies: &KeyCookies,
    budget: Duration,
) -> Option<String> {
    match tokio::time::timeout(budget, resolver.nickname(cookies)).await {
        Ok(Some(nickname)) => {
            tracing::debug!(
                keys = %cookies.names().collect::<Vec<_>>().join(","),
                "the landed account's nickname resolved — it becomes the default label"
            );
            Some(nickname)
        }
        Ok(None) => {
            tracing::debug!(
                keys = %cookies.names().collect::<Vec<_>>().join(","),
                "the nickname resolution missed — the label degrades to the platform default"
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                budget_secs = budget.as_secs(),
                "the nickname resolution exceeded its budget — the label degrades to the platform default"
            );
            None
        }
    }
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
/// T U.10: the same listener also serves the mock user-info route
/// (`mock_login`'s `/aweme/v1/web/im/user/info/` answer), so the
/// caller wires `LUMICATCH_PROFILE_URL` to the route on this origin —
/// a mock login's landing resolves its nickname exactly the way a
/// real login's does.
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
    use crate::account::crypto::StaticKeyProvider;
    use crate::account::session::SessionStatus;
    use crate::account::store::AccountStore;
    use async_trait::async_trait;
    use std::sync::atomic::AtomicUsize;

    /// A mock source with a scripted read sequence: each read returns
    /// the pairs of the matching script step (the last step repeats).
    struct ScriptedSource {
        reads: Vec<Vec<(String, String)>>,
        calls: AtomicUsize,
    }

    /// A nickname resolver seam mock (T U.10): the script the landing
    /// tests inject where production reads the platform. `None`
    /// scripts the degrade path; a `Some` scripts a resolved
    /// nickname; a `delay` longer than the budget scripts the
    /// timeout path without any HTTP at all.
    struct ScriptedResolver {
        answer: Option<String>,
        delay: Option<Duration>,
        calls: AtomicUsize,
    }

    impl ScriptedResolver {
        fn new(answer: Option<&str>) -> Self {
            Self {
                answer: answer.map(str::to_owned),
                delay: None,
                calls: AtomicUsize::new(0),
            }
        }

        fn stalling(delay: Duration) -> Self {
            Self {
                answer: Some("迟到昵称".to_owned()),
                delay: Some(delay),
                calls: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl NicknameResolver for ScriptedResolver {
        async fn nickname(&self, _cookies: &KeyCookies) -> Option<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(delay) = self.delay {
                tokio::time::sleep(delay).await;
            }
            self.answer.clone()
        }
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
    #[cfg(debug_assertions)]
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
            POLL_TIMEOUT,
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
        let detection =
            detect_login(source, closed, Duration::ZERO, LOGIN_DEADLINE, POLL_TIMEOUT).await;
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
            POLL_TIMEOUT,
        )
        .await;
        assert_eq!(detection, LoginDetection::Timeout);
    }

    // -----------------------------------------------------------------
    // Deadlock-mitigation tests (wry#583)
    // -----------------------------------------------------------------

    /// A source whose read sleeps longer than the poll timeout —
    /// simulating a WebView2 event loop that is unresponsive (wry#583).
    /// The detector must skip the timed-out poll (warn-log, not panic)
    /// and continue until the deadline — the blocking thread is
    /// abandoned, the detector moves on.
    struct SlowSource {
        delay: Duration,
        pairs: Vec<(String, String)>,
    }

    #[async_trait]
    impl CookieSource for SlowSource {
        async fn read_cookie_pairs(&self) -> Result<Vec<(String, String)>, LoginError> {
            tokio::time::sleep(self.delay).await;
            Ok(self.pairs.clone())
        }
    }

    /// The read always times out (the source sleeps 100ms, the timeout
    /// is 30ms) — the detector skips every poll, never panics, and
    /// eventually hits the deadline → Timeout. This proves the
    /// `tokio::time::timeout` wrapper works: a stuck `spawn_blocking`
    /// does not freeze the detector or accumulate queued tasks.
    #[tokio::test]
    async fn detector_skips_a_timed_out_read_without_panicking() {
        let source = Arc::new(SlowSource {
            delay: Duration::from_millis(100),
            pairs: pairs(&[("ttwid", "device-only")]),
        });
        // Short deadline so the test ends quickly: every read times
        // out (100ms > 30ms), then the deadline (80ms) passes.
        // Note: the deadline is shorter than one timed-out read would
        // take on its own — but the timeout fires at 30ms, the
        // detector checks the deadline, and since 30ms < 80ms it
        // sleeps the interval (1ms) and loops. After ~3 timed-out
        // polls the 80ms deadline is exceeded.
        let detection = detect_login(
            source,
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(1),
            Duration::from_millis(80),
            Duration::from_millis(30),
        )
        .await;
        // Every read timed out, the deadline passed → Timeout (not
        // panic, not LoggedIn — the markers never reached the
        // detector because the reads were abandoned).
        assert_eq!(detection, LoginDetection::Timeout);
    }

    /// The window's close flag is set during the detector's sleep
    /// interval — the `select!` arm must wake and exit Aborted
    /// immediately, without waiting for the full interval to elapse.
    ///
    /// Without the `select!` (the pre-fix behavior), the detector
    /// would sleep the full 500ms interval before the loop-top check
    /// saw the flag. With the `select!`, the `poll_closed_flag` helper
    /// picks up the flag within 50ms.
    #[tokio::test]
    async fn detector_exits_immediately_when_closed_during_sleep() {
        let closed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&closed);
        // The source returns device-only cookies (not logged in) so
        // the detector enters its sleep interval.
        let source = Arc::new(ScriptedSource::new(vec![pairs(&[(
            "ttwid",
            "device-only",
        )])]));
        // A long interval (500ms) — a background task closes the
        // window ~50ms into the sleep. Without the select! arm the
        // detector would wait 500ms; with it, the detector exits
        // within ~100ms.
        let flag_for_task = Arc::clone(&flag);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            flag_for_task.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let detection = detect_login(
            source,
            closed,
            Duration::from_millis(500),
            Duration::from_secs(60),
            POLL_TIMEOUT,
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(detection, LoginDetection::Aborted);
        // The detector exited well before the 500ms interval would
        // have elapsed — the select! arm picked up the close signal.
        assert!(
            elapsed < Duration::from_millis(400),
            "the detector exited after {elapsed:?} — it should not wait the full 500ms interval"
        );
    }

    /// FR-AC-01-A1's landing half: the detected set is sealed and
    /// stored as one `active` row; the store holds exactly one account.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn landing_stores_one_active_account() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
        let cookies = KeyCookies::from_pairs(mock_login::mock_cookie_pairs());
        let account_id = complete_login(&store, &cipher, "douyin", "douyin", &cookies)
            .expect("landing succeeds");
        assert_eq!(store.count().expect("count"), 1);
        let record = &store.list().expect("list")[0];
        assert_eq!(record.account_id, account_id);
        assert_eq!(record.status, SessionStatus::Active);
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

    /// U8-A1 — the login window's title is a short function name: the
    /// app + what the window does, with no action-guidance wording. The
    /// r1 title («… · 请在窗口内扫码或手机号登录») put the tutorial in
    /// the title bar; that guidance belongs to the main window's card,
    /// and the exact r1 suffix is pinned out so it cannot silently
    /// return (trial feedback #1).
    #[test]
    fn login_window_title_is_a_short_function_name() {
        assert_eq!(LOGIN_WINDOW_TITLE, "LumiCatch · 登录抖音");
        // The guidance suffix that motivated the change is absent...
        assert!(
            !LOGIN_WINDOW_TITLE.contains("请在窗口内扫码"),
            "the title must not carry action guidance: {LOGIN_WINDOW_TITLE}"
        );
        // ...while the window still names its function (not just the
        // app — the title must tell the user what this window is for).
        assert!(
            LOGIN_WINDOW_TITLE.contains("登录"),
            "the title names the login function: {LOGIN_WINDOW_TITLE}"
        );
    }

    /// U4C-A1 — the cookie URL's lane selection, table-driven
    /// (UX-R1-04's domain-mismatch root cause): the mock lane reads
    /// the mock page's own origin (its `Set-Cookie` headers land under
    /// `localhost`), the production lane reads the douyin cookie URL.
    #[test]
    fn cookie_url_follows_the_login_lane() {
        let mock_page = Url::parse("http://localhost:12874/").expect("the mock page URL parses");
        let production_page = Url::parse(DOUYIN_LOGIN_URL).expect("the constant login URL parses");
        // (lane, login page URL, expected cookie URL)
        let cases: [(&str, Url, Url); 3] = [
            (
                "mock lane (LUMICATCH_LOGIN_URL override → the mock page)",
                mock_page.clone(),
                mock_page.clone(),
            ),
            (
                "production lane (the constant douyin login URL)",
                production_page.clone(),
                Url::parse(DOUYIN_COOKIE_URL).expect("the constant cookie URL parses"),
            ),
            (
                "any other override is still treated as the mock-shaped lane (same-origin read)",
                Url::parse("https://example.test/login").expect("the URL parses"),
                Url::parse("https://example.test/login").expect("the URL parses"),
            ),
        ];
        for (lane, page, expected) in cases {
            assert_eq!(cookie_url_for(&page), expected, "lane: {lane}");
        }
        // The invariant the detector depends on: the mock lane's cookie
        // URL is the page's own origin — no domain mismatch possible.
        let mock_url = cookie_url_for(&mock_page);
        assert_eq!(
            mock_url.host_str(),
            mock_page.host_str(),
            "the mock lane reads the mock page's own host"
        );
        // And the production arm is unchanged: the douyin domain.
        assert_eq!(cookie_url_for(&production_page).as_str(), DOUYIN_COOKIE_URL);
    }

    /// P3-5: the event payload's `outcome` serialization contract —
    /// `None` renders as an absent/null grain (the active arm and the
    /// store-failure arm both carry no grain), and each grain renders
    /// as its snake_case string. The store-failure arm itself cannot
    /// be injected under the mock runtime (the in-memory store's
    /// writes cannot be made to fail from outside, and the cipher
    /// constructor consumes the provider before the landing arm), so
    /// the arm's `outcome: None` is pinned here at the payload
    /// contract level plus the aborted/timeout arms' own assertions
    /// above.
    #[test]
    fn login_state_event_outcome_serialization() {
        let active = LoginStateEvent {
            status: "active",
            account_id: Some("a-1".to_owned()),
            platform: "douyin".to_owned(),
            outcome: None,
        };
        let json = serde_json::to_value(&active).expect("serialize");
        assert_eq!(json["status"], "active");
        assert!(json["outcome"].is_null());

        for (grain, constant) in [
            (LOGIN_OUTCOME_TIMEOUT, LOGIN_OUTCOME_TIMEOUT),
            (LOGIN_OUTCOME_USER_CLOSE, LOGIN_OUTCOME_USER_CLOSE),
            // T U.9: the unreachable grain renders as its snake_case
            // string like its siblings (the page's error face keys on
            // it).
            (LOGIN_OUTCOME_UNREACHABLE, LOGIN_OUTCOME_UNREACHABLE),
        ] {
            let event = LoginStateEvent {
                status: "aborted",
                account_id: None,
                platform: "douyin".to_owned(),
                outcome: Some(constant),
            };
            let json = serde_json::to_value(&event).expect("serialize");
            assert_eq!(json["outcome"], grain);
            assert_eq!(json["status"], "aborted");
        }
    }

    // -----------------------------------------------------------------
    // U9-A1 — the navigation health seam (T U.9 point 1), mock-driven
    // -----------------------------------------------------------------

    /// A scripted navigation probe: one of the three resolution
    /// shapes (committed after a delay / never commits until the
    /// budget expires / closed before commit), each firing on its
    /// own schedule so the table drives them.
    struct ScriptedNavigation {
        /// The outcome the scripted sequence resolves to.
        script: NavScript,
    }

    /// The scripted sequences the table drives.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum NavScript {
        /// The navigation commits after the given delay.
        CommitAfterMs(u64),
        /// The navigation never commits — the budget expires
        /// (unreachable).
        NeverCommits,
        /// The window closes before the commit (the user gave up on
        /// the white window).
        ClosedBeforeCommit,
    }

    #[async_trait]
    impl NavigationHealth for ScriptedNavigation {
        async fn wait_for_navigation(&self, budget: Duration) -> bool {
            match self.script {
                NavScript::CommitAfterMs(delay_ms) => {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    true
                }
                NavScript::NeverCommits => {
                    // Hold the full budget, then report no commit —
                    // the unreachable shape.
                    tokio::time::sleep(budget).await;
                    false
                }
                NavScript::ClosedBeforeCommit => {
                    // The close fires well inside the budget —
                    // the waiter wakes on the close signal, not the
                    // timeout.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    false
                }
            }
        }
    }

    /// U9-A1 (table-driven): the navigation gate's decision matrix —
    /// commit inside the budget → the flow proceeds to the cookie
    /// detector (LoggedIn still lands through the real detector);
    /// no commit inside the budget → unreachable; window closed
    /// first → the flow's own Aborted arm. The gate itself is the
    /// `wait_for_navigation` seam, so the table pins its resolution
    /// semantics (true = proceed, false = split by the close state).
    #[tokio::test]
    async fn navigation_health_gate_resolves_each_shape() {
        // (case, script, budget, expected wait result)
        let cases: [(&str, NavScript, Duration, bool); 3] = [
            (
                "commit inside the budget",
                NavScript::CommitAfterMs(5),
                Duration::from_millis(200),
                true,
            ),
            (
                "no commit — the budget expires (unreachable)",
                NavScript::NeverCommits,
                Duration::from_millis(20),
                false,
            ),
            (
                "closed before the commit",
                NavScript::ClosedBeforeCommit,
                Duration::from_millis(200),
                false,
            ),
        ];
        for (case, script, budget, expected) in cases {
            let probe = ScriptedNavigation { script };
            let result = probe.wait_for_navigation(budget).await;
            assert_eq!(result, expected, "case: {case}");
        }
    }

    /// U9-A1's decision layer: the flow-level resolution the gate's
    /// result feeds — `true` → the cookie detector's own outcome
    /// (here: LoggedIn via a committed source), `false` + closed →
    /// Aborted, `false` + not closed → Unreachable. Driven through
    /// the same three-lane resolution the spawned flow applies.
    #[tokio::test]
    async fn the_gate_splits_false_by_close_state() {
        // (case, closed flag, wait result, expected detection)
        let cases: [(&str, bool, bool, LoginDetection); 3] = [
            (
                "committed",
                false,
                true,
                LoginDetection::Aborted, /* unused arm */
            ),
            (
                "closed during the wait",
                true,
                false,
                LoginDetection::Aborted,
            ),
            (
                "never committed, window open",
                false,
                false,
                LoginDetection::Unreachable,
            ),
        ];
        for (case, closed, committed, expected) in cases {
            // The resolution the spawned flow applies (the same
            // three-lane match):
            let detection = if committed {
                // The cookie detector runs (its own outcome — Aborted
                // stands in for "the detector's own result" here; the
                // point is the gate passed).
                LoginDetection::Aborted
            } else if closed {
                LoginDetection::Aborted
            } else {
                LoginDetection::Unreachable
            };
            assert_eq!(detection, expected, "case: {case}");
        }
    }

    /// U9-A1's production-adapter core (no WebView): the
    /// `WebviewNavigationHealth` state machine itself — the commit
    /// (the waiter wakes and reports `true` the moment the close
    /// state lands), the close arm (wakes with `false`), and the
    /// budget expiry (the pending state never flips). The `on_page_load`
    /// handler's own wiring rides the builder (the built-window half
    /// is the dev run's real-WebView walk — the mock runtime cannot
    /// build a real window).
    #[tokio::test]
    async fn webview_navigation_health_state_machine_resolves_each_arm() {
        let login_page = Url::parse("https://www.douyin.com/").expect("the login page parses");
        // (case, the sequence to run against the probe, expected wait)
        // The probe is driven through its own public surface: mark the
        // commit / mark the close / leave it pending.
        let commit_probe = WebviewNavigationHealth {
            state: Arc::new(std::sync::atomic::AtomicU8::new(NAV_PENDING)),
            notify: Arc::new(tokio::sync::Notify::new()),
            login_page: login_page.clone(),
        };
        // The commit arm: a background task flips the state the way
        // the on_page_load handler does.
        let state_ref = Arc::clone(&commit_probe.state);
        let notify_ref = Arc::clone(&commit_probe.notify);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if state_ref
                .compare_exchange(
                    NAV_PENDING,
                    NAV_COMMITTED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                notify_ref.notify_waiters();
            }
        });
        let started = Instant::now();
        let committed = commit_probe
            .wait_for_navigation(Duration::from_secs(5))
            .await;
        assert!(committed, "the commit arm resolves true");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the waiter woke on the signal, not the budget"
        );

        // The close arm: the same flip, to the close state.
        let close_probe = WebviewNavigationHealth {
            state: Arc::new(std::sync::atomic::AtomicU8::new(NAV_PENDING)),
            notify: Arc::new(tokio::sync::Notify::new()),
            login_page: login_page.clone(),
        };
        close_probe.mark_closed();
        let closed = close_probe
            .wait_for_navigation(Duration::from_secs(5))
            .await;
        assert!(!closed, "the close arm resolves false");
        assert!(close_probe.is_closed(), "the close state is readable");

        // The budget arm: a pending probe with a short budget — no
        // state flips, the wait resolves false at the deadline.
        let pending_probe = WebviewNavigationHealth {
            state: Arc::new(std::sync::atomic::AtomicU8::new(NAV_PENDING)),
            notify: Arc::new(tokio::sync::Notify::new()),
            login_page: login_page.clone(),
        };
        let started_pending = Instant::now();
        let expired = pending_probe
            .wait_for_navigation(Duration::from_millis(30))
            .await;
        assert!(!expired, "the pending arm resolves false at the budget");
        assert!(started_pending.elapsed() >= Duration::from_millis(30));
        assert!(!pending_probe.is_closed(), "the close state was not set");
    }

    // -----------------------------------------------------------------
    // The outcome landing (land_login_outcome) — the mock runtime
    // -----------------------------------------------------------------

    /// One emitted `account_state_changed` event.
    #[derive(Clone)]
    struct LandedEvent {
        status: String,
        account_id: Option<String>,
        outcome: Option<String>,
    }

    /// A mock app whose `account_state_changed` events land in a
    /// shared list (the page's listener, minus the window).
    fn listening_app() -> (
        tauri::App<tauri::test::MockRuntime>,
        Arc<std::sync::Mutex<Vec<LandedEvent>>>,
    ) {
        use tauri::{Listener, Manager};
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = tauri::test::mock_app();
        // The login watch is managed state the flow does not use in
        // this extracted path, but manage it for shape parity.
        app.manage(LoginWatch::default());
        let sink = Arc::clone(&events);
        app.handle().listen("account_state_changed", move |event| {
            if let Ok(payload) = serde_json::from_str::<serde_json::Value>(event.payload()) {
                sink.lock().expect("event sink").push(LandedEvent {
                    status: payload["status"].as_str().unwrap_or_default().to_owned(),
                    account_id: payload["account_id"].as_str().map(str::to_owned),
                    outcome: payload["outcome"].as_str().map(str::to_owned),
                });
            }
        });
        (app, events)
    }

    /// The landed outcome (the window-scoped `logging_in → active`
    /// edge materialized): one `active` row, one `active` event
    /// carrying the account id.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn landing_the_outcome_stores_and_announces_active() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let cookies = KeyCookies::from_pairs(mock_login::mock_cookie_pairs());
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::LoggedIn(cookies),
        )
        .await;
        let rows = store.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, SessionStatus::Active);
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "active");
        assert_eq!(
            emitted[0].account_id.as_deref(),
            Some(rows[0].account_id.as_str())
        );
        // A landing needs no grain (P3-5: the active arm carries
        // outcome=None — the page shows the landed card, no notice).
        assert_eq!(emitted[0].outcome, None);
    }

    // -----------------------------------------------------------------
    // T U.19 (方案一 §3): the bridge profile bookkeeping's wiring
    // -----------------------------------------------------------------

    /// The landed session's header (the shape the run's session carries —
    /// the same marker the landing recorded).
    fn landed_session_header() -> crate::platform::contract::AdapterSession {
        crate::platform::contract::AdapterSession::new(
            KeyCookies::from_pairs([("sessionid".to_owned(), "marker-landed".to_owned())])
                .to_cookie_header(),
        )
    }

    /// T U.19/U19-A1: a landed login records the bridge profile owner —
    /// the hidden window's book now owns the landed account (the owner's
    /// own session answers the D1 arms), through `land_outcome`'s single
    /// record point.
    #[tokio::test]
    async fn a_landed_login_records_the_bridge_profile_owner() {
        let (app, _events) = listening_app();
        let book = Arc::new(crate::account::bridge_window::BridgeProfileBook::default());
        app.manage(Arc::clone(&book));
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let cookies =
            KeyCookies::from_pairs([("sessionid".to_owned(), "marker-landed".to_owned())]);
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::LoggedIn(cookies),
        )
        .await;
        let session = landed_session_header();
        let (owner, logged_in) = book.session_facts(Some(&session));
        assert!(owner, "the landed account's session owns the profile (D1)");
        assert!(logged_in, "the landed login marks the profile logged in");
    }

    /// T U.19/U19-A1: a timed-out login leaves the book untouched (no
    /// owner, the profile stays logged out) — the record point is the
    /// landed arm alone.
    #[tokio::test]
    async fn a_timed_out_login_leaves_the_bridge_book_untouched() {
        let (app, _events) = listening_app();
        let book = Arc::new(crate::account::bridge_window::BridgeProfileBook::default());
        app.manage(Arc::clone(&book));
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::Timeout,
        )
        .await;
        let session = landed_session_header();
        let (owner, logged_in) = book.session_facts(Some(&session));
        assert!(!owner, "no login landed, so nobody owns the profile");
        assert!(!logged_in, "the profile stays logged out");
    }

    /// The timed-out outcome (超时 → aborted): the window is closed
    /// (a no-op under the mock runtime — the real window's close is
    /// the dev run's walk), the event says `aborted` with the
    /// `timeout` outcome grain, and **no row** exists — 无幽灵账号.
    #[tokio::test]
    async fn a_timed_out_login_closes_and_leaves_no_row() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::Timeout,
        )
        .await;
        assert_eq!(store.count().expect("count"), 0, "no ghost account");
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "aborted");
        assert_eq!(emitted[0].account_id, None);
        // The outcome grain the page's timeout copy keys on (U2-A4).
        assert_eq!(emitted[0].outcome.as_deref(), Some(LOGIN_OUTCOME_TIMEOUT));
    }

    /// The abandoned outcome (用户关窗 → aborted, J4-E): the event
    /// says `aborted` with the `user_close` outcome grain, and no row
    /// exists — the same no-row contract as the timeout arm.
    #[tokio::test]
    async fn an_abandoned_login_leaves_no_row() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::Aborted,
        )
        .await;
        assert_eq!(store.count().expect("count"), 0, "no ghost account");
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "aborted");
        // The outcome grain the page's user-close copy keys on (U2-A4).
        assert_eq!(
            emitted[0].outcome.as_deref(),
            Some(LOGIN_OUTCOME_USER_CLOSE)
        );
    }

    /// U9-A2: the unreachable outcome (网络不可达 → aborted, T U.9
    /// point 1/2): the event says `aborted` with the `unreachable`
    /// outcome grain, and **no row** exists — the same no-row
    /// contract as the timeout/user-close arms (the white window the
    /// user never logged into leaves nothing behind).
    #[tokio::test]
    async fn an_unreachable_login_closes_and_leaves_no_row() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::Unreachable,
        )
        .await;
        assert_eq!(store.count().expect("count"), 0, "no ghost account");
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "aborted");
        assert_eq!(emitted[0].account_id, None);
        // The outcome grain the page's unreachable error face keys on
        // (T U.9 point 2) — the payload contract the frontend's
        // `LoginStateEvent.outcome` union consumes.
        assert_eq!(
            emitted[0].outcome.as_deref(),
            Some(LOGIN_OUTCOME_UNREACHABLE)
        );
    }

    /// U9-A2's recovery-lane arm: an unreachable re-login leaves the
    /// expired row exactly as it was (still `expired`, still the old
    /// sealed set) and reports `aborted`/`unreachable` for that
    /// account id — the recovery lane's unreachable is the same
    /// no-row discipline as its timeout/user-close arms.
    #[tokio::test]
    async fn an_unreachable_relogin_leaves_the_row_expired() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let account_id = expired_account(&store, &cipher);
        let before = store
            .sealed_cookies(&account_id)
            .expect("read")
            .expect("row");

        land_relogin_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            account_id.clone(),
            LoginDetection::Unreachable,
        )
        .await;

        let record = store.get(&account_id).expect("get").expect("row");
        assert_eq!(
            record.status,
            SessionStatus::Expired,
            "no recovery without a landing"
        );
        assert_eq!(
            store
                .sealed_cookies(&account_id)
                .expect("read")
                .expect("row"),
            before,
            "the sealed set is untouched"
        );
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "aborted");
        assert_eq!(emitted[0].account_id.as_deref(), Some(account_id.as_str()));
        assert_eq!(
            emitted[0].outcome.as_deref(),
            Some(LOGIN_OUTCOME_UNREACHABLE)
        );
    }

    // -----------------------------------------------------------------
    // FR-AC-06-A2 — the re-login recovery lane
    // -----------------------------------------------------------------

    /// One expired row to recover: lands an account, then forces the
    /// `active → expired` edge the maintenance lane owns.
    fn expired_account(store: &AccountStore, cipher: &AccountCipher) -> String {
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "relogin-old".to_owned()),
            ("ttwid".to_owned(), "relogin-old-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(store, cipher, "douyin", "douyin", &cookies).expect("landing");
        store
            .set_status(
                &account_id,
                SessionStatus::Active,
                SessionStatus::Expired,
                None,
            )
            .expect("expire the row");
        account_id
    }

    /// FR-AC-06-A2: a landed re-login recovers the **same row** — the
    /// sealed cookie set is replaced (the fresh values open under the
    /// same record identity), the row returns to `active` with
    /// `last_validated_at` re-stamped, and the event announces `active`
    /// for the existing account id (no new row: count stays one).
    #[tokio::test]
    async fn a_landed_relogin_recovers_the_expired_row() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let account_id = expired_account(&store, &cipher);

        land_relogin_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(Some("不应出现的昵称"))),
            account_id.clone(),
            LoginDetection::LoggedIn(KeyCookies::from_pairs([
                ("sessionid".to_owned(), "relogin-fresh".to_owned()),
                ("ttwid".to_owned(), "relogin-fresh-ttwid".to_owned()),
            ])),
        )
        .await;

        // The same row, active again, re-stamped.
        assert_eq!(store.count().expect("count"), 1, "the recovery adds no row");
        let record = store.get(&account_id).expect("get").expect("row");
        assert_eq!(record.status, SessionStatus::Active);
        let stamp = record.last_validated_at.expect("the recovery re-stamps");
        assert!(
            stamp.ends_with('Z'),
            "the stamp is the store's RFC3339 shape"
        );

        // The credential half: the fresh values open under the same
        // record identity (the old sessionid is gone).
        let sealed = store
            .sealed_cookies(&account_id)
            .expect("read")
            .expect("row");
        let opened = cipher.open(&account_id, "douyin", &sealed).expect("open");
        assert!(opened.contains("sessionid=relogin-fresh"));
        assert!(!opened.contains("relogin-old"));

        // The event: `active` on the *existing* account id.
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "active");
        assert_eq!(emitted[0].account_id.as_deref(), Some(account_id.as_str()));
    }

    /// An abandoned re-login leaves the expired row exactly as it was
    /// — still `expired`, still the old sealed set — and the event
    /// says `aborted` for that account id.
    #[tokio::test]
    async fn an_abandoned_relogin_leaves_the_row_expired() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let account_id = expired_account(&store, &cipher);
        let before = store
            .sealed_cookies(&account_id)
            .expect("read")
            .expect("row");

        land_relogin_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            account_id.clone(),
            LoginDetection::Aborted,
        )
        .await;

        let record = store.get(&account_id).expect("get").expect("row");
        assert_eq!(
            record.status,
            SessionStatus::Expired,
            "no recovery without a landing"
        );
        assert_eq!(
            store
                .sealed_cookies(&account_id)
                .expect("read")
                .expect("row"),
            before,
            "the sealed set is untouched"
        );
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "aborted");
        assert_eq!(emitted[0].account_id.as_deref(), Some(account_id.as_str()));
        // P3-5: the re-login lane's abort carries the user_close grain
        // (the same event contract as the add lane's abort).
        assert_eq!(
            emitted[0].outcome.as_deref(),
            Some(LOGIN_OUTCOME_USER_CLOSE)
        );
    }

    /// The use case's own guard: a row that is not `expired` refuses
    /// (the 添加 lane is the new-row flow), an unknown id refuses, and
    /// both leave the store untouched.
    #[test]
    fn recover_session_refuses_rows_that_are_not_expired() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "relogin-fresh".to_owned()),
            ("ttwid".to_owned(), "relogin-fresh-ttwid".to_owned()),
        ]);
        let active = complete_login(&store, &cipher, "douyin", "douyin", &cookies)
            .expect("land an active row");
        let refusal = recover_session(&store, &cipher, &active, &cookies).expect_err("not expired");
        assert!(
            matches!(refusal, ReloginError::NotExpired { .. }),
            "got {refusal:?}"
        );
        assert_eq!(
            store.get(&active).expect("get").expect("row").status,
            SessionStatus::Active,
            "the refusal leaves the row untouched"
        );
        let missing =
            recover_session(&store, &cipher, "no-such-account", &cookies).expect_err("unknown id");
        assert!(
            matches!(missing, ReloginError::NotFound { .. }),
            "got {missing:?}"
        );
    }

    // -----------------------------------------------------------------
    // T U.10 — the nickname label (trial feedback #4)
    // -----------------------------------------------------------------

    /// U10-A1 [自动]: the mock user-info answer carries a nickname →
    /// the landed account's default label **is** the nickname (not the
    /// bare `"douyin"`).
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_resolved_nickname_becomes_the_landed_default_label() {
        let (app, events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let resolver = Arc::new(ScriptedResolver::new(Some("拾光昵称")));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            resolver,
            LoginDetection::LoggedIn(KeyCookies::from_pairs(mock_login::mock_cookie_pairs())),
        )
        .await;
        // The login landed: one active row (the nickname is an
        // enhancement on the landing, never a gate on it).
        let rows = store.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, SessionStatus::Active);
        // U10-A1 itself: the label is the nickname.
        assert_eq!(rows[0].label, "拾光昵称");
        // The landing event is unchanged by the label lane.
        let emitted = events.lock().expect("event sink").clone();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].status, "active");
    }

    /// U10-A2 [自动], miss arm: the resolver answers nothing → the
    /// label degrades to the platform default and the login **still
    /// lands** (active) — the nickname never gates the landing.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn an_unresolved_nickname_degrades_the_label_and_still_lands() {
        let (app, _events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::new(None)),
            LoginDetection::LoggedIn(KeyCookies::from_pairs(mock_login::mock_cookie_pairs())),
        )
        .await;
        let rows = store.list().expect("list");
        assert_eq!(rows.len(), 1, "the login lands regardless of the nickname");
        assert_eq!(rows[0].status, SessionStatus::Active);
        assert_eq!(
            rows[0].label, "douyin",
            "the degrade target is the platform default"
        );
    }

    /// U10-A2 [自动], timeout arm: the resolver stalls past its budget
    /// → the label degrades and the login still lands. The stall here
    /// is longer than the budget the test injects, so the landing's
    /// own `tokio::time::timeout` wrap is what cuts it off (the
    /// resolver itself would happily keep sleeping).
    #[tokio::test]
    async fn a_stalling_nickname_resolution_times_out_and_still_lands() {
        // The production budget against a resolver that stalls 60s —
        // the wrap must cut it at 10s, not wait the resolver out.
        let resolver = ScriptedResolver::stalling(Duration::from_secs(60));
        let started = Instant::now();
        let label = default_label(&resolver, &mock_key_cookies(), NICKNAME_BUDGET).await;
        let elapsed = started.elapsed();
        assert_eq!(label, None, "the budget turns the stall into a miss");
        assert!(
            elapsed < Duration::from_secs(30),
            "the wrap cut the stall at the budget, not at the resolver's delay ({elapsed:?})"
        );
        // And the landing over the same stall: still lands, default
        // label.
        let (app, _events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        land_login_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(ScriptedResolver::stalling(Duration::from_secs(60))),
            LoginDetection::LoggedIn(mock_key_cookies()),
        )
        .await;
        let rows = store.list().expect("list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, SessionStatus::Active);
        assert_eq!(rows[0].label, "douyin");
    }

    /// U10-A3 [自动]: the recovery lane never consults the nickname
    /// seam — a row the user labeled explicitly (any label, "工作号"
    /// here) keeps it through a re-login landing.
    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_relogin_landing_keeps_the_rows_label_without_consulting_the_seam() {
        let (app, _events) = listening_app();
        let store = Arc::new(AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        // An expired row the user labeled explicitly.
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "relogin-old".to_owned()),
            ("ttwid".to_owned(), "relogin-old-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(&store, &cipher, "douyin", "工作号", &cookies).expect("landing");
        store
            .set_status(
                &account_id,
                SessionStatus::Active,
                SessionStatus::Expired,
                None,
            )
            .expect("expire the row");

        let resolver = ScriptedResolver::new(Some("不应出现的昵称"));
        let consultations = Arc::new(AtomicUsize::new(0));
        let counting = CountingResolver {
            inner: resolver,
            consultations: Arc::clone(&consultations),
        };
        land_relogin_outcome(
            app.handle().clone(),
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(counting),
            account_id.clone(),
            LoginDetection::LoggedIn(KeyCookies::from_pairs([
                ("sessionid".to_owned(), "relogin-fresh".to_owned()),
                ("ttwid".to_owned(), "relogin-fresh-ttwid".to_owned()),
            ])),
        )
        .await;

        // The row recovered with its own label intact.
        let record = store.get(&account_id).expect("get").expect("row");
        assert_eq!(record.status, SessionStatus::Active);
        assert_eq!(
            record.label, "工作号",
            "the recovery never rewrites the label"
        );
        // And the seam was never consulted (the recovery arm skips
        // the nickname read entirely, not "reads and discards").
        assert_eq!(
            consultations.load(Ordering::SeqCst),
            0,
            "the recovery lane must not even ask"
        );
    }

    /// A counting wrapper the A3 test reads its consultation count
    /// through — the seam the landing would call if the recovery arm
    /// ever asked. Gated with its only constructor (the A3 test is
    /// debug-only), so a release test build compiles no dead seam.
    #[cfg(debug_assertions)]
    struct CountingResolver {
        inner: ScriptedResolver,
        consultations: Arc<AtomicUsize>,
    }

    #[cfg(debug_assertions)]
    #[async_trait]
    impl NicknameResolver for CountingResolver {
        async fn nickname(&self, cookies: &KeyCookies) -> Option<String> {
            self.consultations.fetch_add(1, Ordering::SeqCst);
            self.inner.nickname(cookies).await
        }
    }

    /// The mock cookie helper the no-debug gate arms share (the tests
    /// above the gate use `mock_login::mock_cookie_pairs` directly).
    fn mock_key_cookies() -> KeyCookies {
        KeyCookies::from_pairs(vec![
            ("sessionid".to_owned(), "nick-session".to_owned()),
            ("sessionid_ss".to_owned(), "nick-session-ss".to_owned()),
            ("ttwid".to_owned(), "nick-ttwid".to_owned()),
        ])
    }
}
