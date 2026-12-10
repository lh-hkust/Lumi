//! The hidden bridge window and the eval round-trip lane (T U.19; design
//! `phases/page-bridge-design.md` §4.4/§5.3/§7 Wave 2) — the app-side
//! implementation of the [`PageBridge`] port (T U.18b's seam).
//!
//! # What lands here
//!
//! | Piece | What it is |
//! |---|---|
//! | [`HOOK_SCRIPT`] | The §4.4 page fetch hook, **verbatim** — the `initialization_script` constant and the mock bridge page's inline script share this one source (U19-A2) |
//! | [`BridgeProfileBook`] | 方案一 §3's profile-owner accounting: the last landed WebView login owns the hidden window's shared profile; a non-owner's GATED request degrades to the direct chain (D2) |
//! | [`BridgePageHost`] | The window-handle seam (U19-A3: 窗口句柄 trait 化) — `ensure_ready`/`dispatch`/`collect` as data-in/data-out, so the automated suite drives the lane with a scripted host while the production adapter below is a thin WebView wrapper |
//! | [`bridge_fetch`] | The §4.4 Rust half: one dispatch, then `takeDone` polls on a ~150ms cadence until this job settles or the fetch budget expires |
//! | [`BridgeWindowClient`] | The [`PageBridge`] implementation: protocol validations (P4/P8), the lazy open (first bridge-verdict fetch opens the window; an idle-closed window reopens the same way), the D5 cooldown, and the routing facts from the book |
//! | `WebViewPageHost` | The production host: `visible(false)` + `initialization_script` + the auxiliary `on_page_load` probe (NavigationHealth's precedent — observation only), the eval dispatch/collect under the wry#583 discipline, and the 120s idle close (P8) |
//!
//! # The channel (design §2e/§4.4)
//!
//! Rust→page is `eval`/`eval_with_callback` (the classic `ExecuteScript`:
//! synchronous completion value, never a Promise — WebView2Feedback #416);
//! page→Rust is a **second eval reading the hook's settled queue back**
//! (`takeDone`), so the whole round-trip needs zero IPC authorization, zero
//! CORS/CSP surface, zero loopback listeners — and the page runs **zero
//! timers** of its own (the polling cadence lives on the Rust side, immune
//! to the hidden window's timer throttling).
//!
//! # wry#583 discipline (login.rs's precedent)
//!
//! Every WebView call rides `spawn_blocking` + `tokio::time::timeout`; the
//! `eval_with_callback` callbacks run on the WebView2 event-loop thread and
//! only hand their string to a oneshot channel — they never block and never
//! call back into the WebView. The window's close is observed through the
//! [`BridgeWatch`] flag (the LoginWatch pattern), not by polling the
//! window.
//!
//! # Wiring state
//!
//! The login landing records the book's owner ([`login`](crate::account::
//! login)'s `land_outcome` LoggedIn arm — the single point; paste logins
//! never pass through it, so the profile is untouched). The app registers
//! the client only on the mock lane (`LUMICATCH_MOCK_BRIDGE=1`, debug
//! builds, `mock_bridge`'s page) — the default keeps [`NoBridge`] until T
//! U.20 injects the production lane after the real-platform PoC (§7's
//! gate), so the default behavior stays byte-identical.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tauri::webview::PageLoadEvent;
use tauri::{Manager, Runtime, WebviewWindow, WebviewWindowBuilder};
use url::Url;

use crate::account::cookies::KeyCookies;
use crate::platform::contract::AdapterSession;
use crate::platform::douyin::bridge::{
    BridgeAnswer, BridgeError, BridgeMethod, BridgeRequest, BridgeRouteFacts, PageBridge,
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// The hidden bridge window's label (the window-event router matches it).
pub const BRIDGE_WINDOW_LABEL: &str = "douyin-bridge";

/// The hidden bridge window's title — a label for the window list, nothing
/// more (the window is `visible(false)`; the title never renders for the
/// user).
const BRIDGE_WINDOW_TITLE: &str = "LumiCatch · 抖音桥接";

/// The hidden window's execution page (P5): the reference's own choice —
/// `douyin.com/user/self`, the page whose webmssdk hook signs the page-side
/// fetch (T2 §3.1's window family; the behavior evidence). The page shares
/// the **default WebView profile** with the login window (P16 — no
/// `data_directory` on the builder), so the login window's landed cookies
/// are the cookies the page fetch carries.
const DOUYIN_BRIDGE_PAGE_URL: &str = "https://www.douyin.com/user/self";

/// The page-side API origin the forwarded request URLs build on (§4.4's
/// forwarding rule: `https://www.douyin.com<path>?<剥离后的 query>` — a
/// same-origin fetch from the loaded page, so no CORS surface exists).
const DOUYIN_API_ORIGIN: &str = "https://www.douyin.com";

/// The collect poll cadence (§4.4: ~150ms — the page never runs a timer of
/// its own, so the hidden window's Chromium timer throttling is never on
/// the critical path; U-B3's measured-parameter note).
const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// One bridge fetch's total budget (dispatch + polls) — the P8/P11
/// semantics the router's retry ladder sits above (each ladder attempt is
/// one `fetch`, one budget). 10s aligns with the preview card's own total
/// budget (`meta`'s `_REQUEST_TIMEOUT_SECONDS` family).
const FETCH_BUDGET: Duration = Duration::from_secs(10);

/// One `eval_with_callback` answer's wait: the callback lands in
/// milliseconds on a healthy WebView2 event loop (login's `POLL_TIMEOUT`
/// calibration); a stuck loop gives the degrading `Timeout` instead of
/// hanging the fetcher.
const COLLECT_TIMEOUT: Duration = Duration::from_secs(3);

/// One eval **send**'s budget (the dispatcher message to the event loop —
/// `eval`/`eval_with_callback` returns after the send; the answer rides
/// the callback).
const EVAL_SEND_TIMEOUT: Duration = Duration::from_secs(3);

/// The window-open budget (builder + navigation re-issue; login's
/// `NAVIGATION_BUDGET` calibration).
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the page may take to load and self-report the hook (the eval
/// probe below) before the open degrades as `PageLoadFailed` (D5).
const READINESS_BUDGET: Duration = Duration::from_secs(15);

/// The readiness probe's cadence.
const PROBE_INTERVAL: Duration = Duration::from_millis(300);

/// The idle-close budget (P8: 空闲 120s 关窗 — every bridge call resets the
/// idle clock; the next bridge request reopens the window, the same
/// lazy-open lane).
const IDLE_CLOSE_BUDGET: Duration = Duration::from_secs(120);

/// The idle closer's tick.
const IDLE_TICK: Duration = Duration::from_secs(1);

/// The collect inbox's retention cap (see `WebViewPageHost::collect`): a
/// healthy lane holds one entry per in-flight fetch; the cap only bounds
/// pathological growth.
const INBOX_CAP: usize = 64;

// ---------------------------------------------------------------------------
// The §4.4 page fetch hook (verbatim — the single source both lanes embed)
// ---------------------------------------------------------------------------

/// The §4.4 hook script, **verbatim** (U19-A2's single source): the
/// `initialization_script` below and the mock bridge page's inline script
/// embed this one constant, so the two lanes cannot drift. The discipline
/// the script itself carries:
///
/// - **Idempotent guard** (`if (window.__lumiBridge) return;`) — the
///   initialization script re-runs on every navigation;
/// - **Zero timers** — no `setTimeout`/`setInterval` anywhere: the polling
///   cadence is Rust-side, so the hidden window's throttled timers are
///   never on the critical path (§2d's inference, defended structurally);
/// - **No `window.fetch` patching** — the hook only **adds**
///   `window.__lumiBridge` for Rust to call; the page's own fetch (the
///   webmssdk hook's signing surface — the whole point of this channel) is
///   borrowed, never replaced (§4.4's 纪律 note);
/// - `exec` returns the job id synchronously (the classic `ExecuteScript`
///   never awaits a Promise), and the async fetch settles into the
///   in-memory queue Rust drains with `takeDone`.
pub const HOOK_SCRIPT: &str = r#"(function () {
  if (window.__lumiBridge) return;            // 幂等（每次导航重注入）
  var seq = 0, pending = [], settled = [];
  window.__lumiBridge = {
    // Rust 派单：eval("window.__lumiBridge.exec({...})") —— 同步返回 job id（经典
    // ExecuteScript 不等 Promise，故 exec 立即返回）
    exec: function (req) {                    // req: {id, url, method, form}
      var job = { id: req.id, state: 'running' };
      pending.push(job);
      // 页面原生 fetch（已被 webmssdk 挂钩——这正是本通道的全部意义）；
      // 同源请求（douyin.com 页面 → douyin.com API），无 CORS。
      var init = { method: req.method, credentials: 'include' };
      if (req.method === 'POST' && req.form) {
        init.headers = { 'Content-Type': 'application/x-www-form-urlencoded' };
        init.body = req.form;
      }
      fetch(req.url, init)
        .then(function (r) { return r.text().then(function (t) {
          job.status = r.status; job.body = t; job.state = 'done';
          settled.push(job); pending = pending.filter(function (j) { return j !== job; });
        }); })
        .catch(function (e) {
          job.error = String(e && e.message || e); job.state = 'net-error';
          settled.push(job); pending = pending.filter(function (j) { return j !== job; });
        });
      return req.id;
    },
    // Rust 取果：eval_with_callback("JSON.stringify(window.__lumiBridge.takeDone())")
    // —— 同步表达式 → JSON 字符串返回；Rust 侧 ~150ms 间隔轮询 + 总超时（P8/P11 语义）
    takeDone: function () {
      var out = settled; settled = [];
      return { done: out, running: pending.length };
    },
    // 未登录探测：响应链交给 Rust 的 is_login_required 分类（P10），hook 不自行判定
    probe: function () { return true; }
  };
})();
"#;

// ---------------------------------------------------------------------------
// The wire faces (§4.4's exec payload / takeDone report)
// ---------------------------------------------------------------------------

/// One dispatched job's page wire shape (§4.4's exec payload):
/// `{id, url, method, form}` — the id is Rust-side (the classic
/// `ExecuteScript` cannot await a Promise, so `exec` returns immediately
/// and Rust never needs the return value), the URL is the §4.4 forwarding
/// form, and `form` is the urlencoded POST body (absent on GET).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeJob {
    /// The Rust-side job id (unique per client).
    pub id: u64,
    /// The full forwarded URL (`https://www.douyin.com<path>?<query>`).
    pub url: String,
    /// GET or POST (the wire's upper-case spelling).
    pub method: BridgeMethod,
    /// The urlencoded form body (POST only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

impl BridgeJob {
    /// Builds the job for one request: the §4.4 forwarding URL plus the
    /// POST form body when the request carries one.
    pub fn new(id: u64, request: &BridgeRequest) -> Self {
        Self {
            id,
            url: bridge_url(request),
            method: request.method,
            form: form_body(request),
        }
    }
}

/// One settled entry the hook's `takeDone` drains (§4.4's job states).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettledJob {
    /// The Rust-side job id this entry settles.
    pub id: u64,
    /// `'done'` (the fetch answered) or `'net-error'` (the fetch threw).
    pub state: String,
    /// The HTTP status (on `'done'`).
    #[serde(default)]
    pub status: Option<u16>,
    /// The raw body text (on `'done'` — P7: precision lives in the text).
    #[serde(default)]
    pub body: Option<String>,
    /// The failure text (on `'net-error'`).
    #[serde(default)]
    pub error: Option<String>,
}

impl SettledJob {
    /// The settled entry as a port answer: `'done'` → the status/body pair;
    /// `'net-error'` → the degrading `Timeout` bucket (the page-side
    /// fetch failed at the network level — the seven-state machine's
    /// closest availability state); anything else (or a malformed
    /// `'done'`) → `RendererGone` — the page is not talking our contract.
    pub fn into_answer(self) -> Result<BridgeAnswer, BridgeError> {
        match self.state.as_str() {
            "done" => match (self.status, self.body) {
                (Some(status), Some(body)) => Ok(BridgeAnswer { status, body }),
                _ => Err(BridgeError::RendererGone),
            },
            "net-error" => Err(BridgeError::Timeout),
            _ => Err(BridgeError::RendererGone),
        }
    }
}

/// One `takeDone` poll's report: the drained settled entries plus the
/// still-running count.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TakeDoneReport {
    /// The entries settled since the last drain.
    #[serde(default)]
    pub done: Vec<SettledJob>,
    /// How many jobs are still pending on the page.
    #[serde(default)]
    pub running: u64,
}

// ---------------------------------------------------------------------------
// The URL/scripts (§4.4's forwarding rule + the exact eval texts)
// ---------------------------------------------------------------------------

/// The page URL one request forwards to (§4.4's rule):
/// `https://www.douyin.com<path>?<剥离后 query>` — same-origin from the
/// loaded page, so the page SDK's signed fetch needs no CORS surface. The
/// query is the bridge request's already-stripped pairs (P6 happened at
/// construction).
pub fn bridge_url(request: &BridgeRequest) -> String {
    let mut url = String::from(DOUYIN_API_ORIGIN);
    url.push_str(&request.path);
    if !request.query.is_empty() {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(request.query.iter())
            .finish();
        url.push('?');
        url.push_str(&query);
    }
    url
}

/// The urlencoded form body for a POST request (§4.4: the hook ships it as
/// the fetch body verbatim); `None` on GET.
pub fn form_body(request: &BridgeRequest) -> Option<String> {
    if request.method != BridgeMethod::Post || request.form.is_empty() {
        return None;
    }
    Some(
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(request.form.iter())
            .finish(),
    )
}

/// The dispatch script: `window.__lumiBridge.exec({...})` — a plain `eval`
/// (fire-and-forget: the job id is Rust-side, and the classic
/// `ExecuteScript` would not await the fetch anyway).
pub fn exec_script(job: &BridgeJob) -> String {
    let payload = serde_json::to_string(job).expect("the bridge job serializes");
    format!("window.__lumiBridge.exec({payload})")
}

/// The collect script — §4.4's exact text: a synchronous expression whose
/// value is the JSON text of the drained report, delivered by
/// `eval_with_callback` as the JSON-encoded completion value (see
/// [`parse_collect_result`]).
pub const TAKE_DONE_SCRIPT: &str = "JSON.stringify(window.__lumiBridge.takeDone())";

/// The readiness probe script: the hook's own existence on the target
/// origin. The origin clause matters: the initialization script runs on
/// **every** document — `about:blank` included — so a bare existence check
/// would pass before the target page ever loads; the origin check keeps
/// readiness meaning "the hook is present **on the bridge page**".
pub fn probe_script(origin: &str) -> String {
    let quoted = serde_json::to_string(origin).expect("the origin serializes");
    format!("JSON.stringify(!!window.__lumiBridge && location.origin === {quoted})")
}

/// Unwraps one `eval_with_callback` result: the classic `ExecuteScript`
/// serializes the completion value into JSON, so `JSON.stringify(...)`
/// arrives as a JSON **string literal** — unwrap that one level, then the
/// report inside. An unparseable answer (a thrown script — the tauri
/// callback contract ignores exceptions on Windows, so a missing hook
/// surfaces as exactly this shape) is the `RendererGone` degrade signal.
pub fn parse_collect_result(raw: &str) -> Result<TakeDoneReport, BridgeError> {
    let inner = unwrap_eval_string(raw)?;
    serde_json::from_str::<TakeDoneReport>(&inner).map_err(|_| BridgeError::RendererGone)
}

/// Unwraps the JSON string envelope around one eval completion value.
fn unwrap_eval_string(raw: &str) -> Result<String, BridgeError> {
    serde_json::from_str::<String>(raw).map_err(|_| BridgeError::RendererGone)
}

// ---------------------------------------------------------------------------
// The profile-owner accounting (方案一 §3)
// ---------------------------------------------------------------------------

/// The hidden window's owner accounting (方案一 §3): the last landed
/// **WebView** login owns the shared profile, so its GATED requests may
/// walk the bridge (D1) and everyone else's degrade to the direct chain
/// (D2 — an unknown owner never matches: an unowned profile's cookies are
/// nobody's to spend).
///
/// The record point is [`login`](crate::account::login)'s `land_outcome`
/// LoggedIn arm — the **single** point, covering the new-row and the
/// recovery lanes (both flow through the same landed branch). The paste
/// login never passes through `land_outcome` (its landing is
/// `complete_login` direct), so a paste login never touches the profile
/// and the ownership stays where it was — the design §3's 原文, held by
/// construction.
#[derive(Default)]
pub struct BridgeProfileBook {
    inner: Mutex<BookInner>,
}

#[derive(Default)]
struct BookInner {
    owner: Option<OwnerMark>,
    logged_in: bool,
}

/// One landed login's ownership mark.
struct OwnerMark {
    account_id: String,
    /// The landed set's `sessionid` (or `sessionid_ss`) value — the
    /// identifying marker a run session must carry to count as the owner
    /// (the run's session arrives as a Cookie header, so the marker is
    /// what the ownership comparison reads).
    session_marker: String,
}

impl BridgeProfileBook {
    /// Records one landed WebView login (the login landing's single call).
    /// `session_marker` is the landed set's login-marker value; a landed
    /// login always carries one (the detector's own rule), but a missing
    /// marker degrades to "owns nothing" rather than matching anyone.
    pub fn record_landed_login(&self, account_id: &str, session_marker: Option<&str>) {
        let mut inner = self.inner.lock().expect("bridge profile book");
        inner.owner = Some(OwnerMark {
            account_id: account_id.to_owned(),
            session_marker: session_marker.unwrap_or_default().to_owned(),
        });
        // The landed login wrote the WebView profile's cookie store (P16:
        // the login window shares the default profile) — the D1 login
        // clause's fact, known from this single point.
        inner.logged_in = true;
    }

    /// D1/D2's pure arms for one run session: whether the session's account
    /// is the profile owner (the session's login-marker value against the
    /// recorded owner's), and whether the profile is logged in. Pure and
    /// side-effect-free: the router calls this on **every** platform entry
    /// (PLAIN endpoints included), so it never opens a window and never
    /// touches the WebView.
    pub fn session_facts(&self, session: Option<&AdapterSession>) -> (bool, bool) {
        let inner = self.inner.lock().expect("bridge profile book");
        let logged_in = inner.logged_in;
        let owner = match (&inner.owner, session) {
            (Some(mark), Some(session)) => {
                !mark.session_marker.is_empty()
                    && login_marker(&KeyCookies::from_cookie_header(session.as_cookie_header()))
                        == Some(mark.session_marker.as_str())
            }
            _ => false,
        };
        (owner, logged_in)
    }

    /// The current owner's account id (the observability surface — the T
    /// U.20b bridge-state reporting's read; `None` while no WebView login
    /// has landed). Ids only, never a marker value.
    pub fn owner_account_id(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("bridge profile book")
            .owner
            .as_ref()
            .map(|mark| mark.account_id.clone())
    }
}

/// The landed set's identifying login-marker value (`sessionid`, falling
/// back to `sessionid_ss` — the [`crate::account::cookies`]
/// `LOGIN_COOKIE_KEYS` family). The login landing extracts it before its
/// blocking task moves the cookie set; the book's record call carries it.
pub fn landed_login_marker(cookies: &KeyCookies) -> Option<String> {
    login_marker(cookies).map(str::to_owned)
}

/// The identifying login-marker value of a retained set (`sessionid`,
/// falling back to `sessionid_ss` — the [`crate::account::cookies`]
/// `LOGIN_COOKIE_KEYS` family).
fn login_marker(cookies: &KeyCookies) -> Option<&str> {
    cookies
        .value("sessionid")
        .or_else(|| cookies.value("sessionid_ss"))
}

// ---------------------------------------------------------------------------
// The window-handle seam (U19-A3: 窗口句柄 trait 化)
// ---------------------------------------------------------------------------

/// The hidden window's eval surface as three data-in/data-out operations
/// (the `CookieSource`/`NavigationHealth` pattern): the automated suite
/// drives the dispatch/collect/timeout lane with a scripted host
/// (U19-A3/A4), while the production adapter below is the thin WebView
/// wrapper the dev run walks (U19-H1).
#[async_trait]
pub trait BridgePageHost: Send + Sync {
    /// Opens the hidden window if closed and waits for the hook's own
    /// self-report (the eval probe) — the lazy-open lane: the first
    /// bridge-verdict fetch opens the window, and an idle-closed window
    /// reopens the same way. `Err` means the window is unusable (open
    /// failure / page-load failure / hook absent — D5's cooldown inputs).
    async fn ensure_ready(&self) -> Result<(), BridgeError>;

    /// The dispatch half: one `window.__lumiBridge.exec({...})` eval.
    async fn dispatch(&self, job: &BridgeJob) -> Result<(), BridgeError>;

    /// The collect half: one `JSON.stringify(window.__lumiBridge.takeDone())`
    /// poll — the drained settled entries plus the running count.
    async fn collect(&self) -> Result<TakeDoneReport, BridgeError>;
}

/// The lane's budgets (test-injectable: the suites shrink them, production
/// keeps the defaults).
#[derive(Debug, Clone, Copy)]
pub struct FetchBudgets {
    /// The collect poll cadence (§4.4's ~150ms).
    pub poll: Duration,
    /// One fetch's total budget (dispatch + polls).
    pub fetch: Duration,
}

impl Default for FetchBudgets {
    fn default() -> Self {
        Self {
            poll: POLL_INTERVAL,
            fetch: FETCH_BUDGET,
        }
    }
}

/// Drives one job through the host's eval round-trip (§4.4's Rust half):
/// one dispatch, then collect polls on the cadence until **this** job
/// settles or the fetch budget expires. The lane owns no policy of its
/// own — the settled entry maps through [`SettledJob::into_answer`], the
/// host's errors surface as-is (the router's translation takes over
/// upstream), and a budget expiry is the degrading `Timeout` (P8/P11's
/// per-attempt bound under the ladder).
pub(crate) async fn bridge_fetch(
    host: &dyn BridgePageHost,
    job: &BridgeJob,
    budgets: &FetchBudgets,
) -> Result<BridgeAnswer, BridgeError> {
    host.dispatch(job).await?;
    let deadline = Instant::now() + budgets.fetch;
    loop {
        tokio::time::sleep(budgets.poll).await;
        let report = host.collect().await?;
        if let Some(settled) = report.done.into_iter().find(|entry| entry.id == job.id) {
            return settled.into_answer();
        }
        if Instant::now() >= deadline {
            return Err(BridgeError::Timeout);
        }
    }
}

/// The idle-close decision (P8: 空闲 120s 无桥请求 → 关窗; the next bridge
/// request reopens — the lazy-open lane). Pure on its inputs so the table
/// suite pins the budget boundary; the closer task below is its only
/// production caller.
pub fn idle_should_close(window_open: bool, idle_for: Duration, budget: Duration) -> bool {
    window_open && idle_for >= budget
}

/// Merges one drain's settled entries into the host's shared inbox,
/// bounded: a healthy lane holds one entry per in-flight fetch, so the cap
/// only prunes pathological growth (the newest entries stay).
fn merge_drained(inbox: &mut Vec<SettledJob>, drained: Vec<SettledJob>, cap: usize) {
    inbox.extend(drained);
    if inbox.len() > cap {
        let excess = inbox.len() - cap;
        inbox.drain(..excess);
    }
}

// ---------------------------------------------------------------------------
// The client (the PageBridge port implementation)
// ---------------------------------------------------------------------------

/// The [`PageBridge`] port implementation over a [`BridgePageHost`] plus
/// the profile book: the protocol validations (P4/P8) before any window
/// work, the lazy open through the host, the dispatch/collect lane, the
/// D5 cooldown, and the routing facts (D1/D2's arms from the book, D5's
/// arm from the cooldown — an idle-closed window is **not** unavailable:
/// it reopens on the fetch, the lazy-open lane; a window that failed to
/// open, failed to load, or lacks the hook is cooled down for the rest of
/// the run and answers unavailable).
pub struct BridgeWindowClient {
    host: Arc<dyn BridgePageHost>,
    book: Arc<BridgeProfileBook>,
    budgets: FetchBudgets,
    /// D5's cooldown: set once `ensure_ready` fails; the rest of the run
    /// walks the direct chain (D5: 本运行内直连).
    cooled: AtomicBool,
    /// The Rust-side job id source (§4.4: ids are Rust-generated).
    job_seq: AtomicU64,
}

impl BridgeWindowClient {
    /// The client over an injected host and book (the suites' seam: a
    /// scripted host plus a real book drives the full client lane).
    pub fn new(host: Arc<dyn BridgePageHost>, book: Arc<BridgeProfileBook>) -> Self {
        Self {
            host,
            book,
            budgets: FetchBudgets::default(),
            cooled: AtomicBool::new(false),
            job_seq: AtomicU64::new(0),
        }
    }

    /// Overrides the lane's budgets (the offline suites' hook — the
    /// paused-clock tests shrink the poll cadence and the fetch budget;
    /// the production wiring keeps the defaults).
    pub fn with_budgets(mut self, budgets: FetchBudgets) -> Self {
        self.budgets = budgets;
        self
    }

    /// The production client: the hidden WebView window host over the
    /// lane-resolved bridge page (see [`bridge_page_url`]). The T U.20
    /// production wiring (post-PoC) and the mock lane's dev wiring
    /// (`LUMICATCH_MOCK_BRIDGE=1`) are this constructor's two callers.
    pub fn for_app<R: Runtime>(
        app: tauri::AppHandle<R>,
        book: Arc<BridgeProfileBook>,
    ) -> Arc<Self> {
        Arc::new(Self::new(
            Arc::new(WebViewPageHost::new(app, bridge_page_url())),
            book,
        ))
    }
}

#[async_trait]
impl PageBridge for BridgeWindowClient {
    fn route_facts(&self, session: Option<&AdapterSession>) -> BridgeRouteFacts {
        // Pure bookkeeping reads — this runs on every platform entry
        // (PLAIN endpoints included), so it never opens a window and
        // never touches the WebView.
        let (account_is_profile_owner, profile_logged_in) = self.book.session_facts(session);
        BridgeRouteFacts {
            account_is_profile_owner,
            profile_logged_in,
            bridge_available: !self.cooled.load(Ordering::SeqCst),
        }
    }

    async fn fetch(&self, request: BridgeRequest) -> Result<BridgeAnswer, BridgeError> {
        if self.cooled.load(Ordering::SeqCst) {
            // D5's cooldown tail: the rest of the run refuses like a gone
            // window — the degrade-to-direct signal, panic-free.
            return Err(BridgeError::RendererGone);
        }
        // P4/P8 first: a refused request never opens a window. (The
        // router seam validated before dispatching here; this is the
        // port's own boundary — the NoBridge default refuses the same
        // way.)
        request.validate()?;
        self.ensure_window().await?;
        let id = self.job_seq.fetch_add(1, Ordering::SeqCst);
        let job = BridgeJob::new(id, &request);
        bridge_fetch(self.host.as_ref(), &job, &self.budgets).await
    }
}

impl BridgeWindowClient {
    /// The lazy open: the first bridge-verdict fetch opens (or the
    /// idle-closed one reopens) the hidden window; an unusable window
    /// cools the bridge down for the rest of the run (D5).
    async fn ensure_window(&self) -> Result<(), BridgeError> {
        if let Err(error) = self.host.ensure_ready().await {
            self.cooled.store(true, Ordering::SeqCst);
            tracing::warn!(
                %error,
                "the hidden bridge window is unusable — the bridge cools down for this run (the direct chain answers)"
            );
            return Err(error);
        }
        Ok(())
    }

    /// (T U.19b, debug builds only) The live PoC's warm-up: open the
    /// hidden window, wait for the hook's readiness, then hold for
    /// `settle` — **before** any request is dispatched.
    ///
    /// Why the PoC needs it: readiness is the §4.4 hook's own self-report,
    /// which is true the moment the document exists on the page's origin —
    /// long before the page's scripts (the webmssdk whose fetch hook is
    /// the whole point of the bridge) have loaded. A canary fired at
    /// readiness would measure an unsigned fetch. The warm-up lets the
    /// page boot first, so the measured fetch meets the settled page. An
    /// unusable window answers here exactly as `fetch` would (the D5
    /// cooldown), so a failed open is never retried by the canary.
    #[cfg(debug_assertions)]
    pub async fn open_and_settle(&self, settle: Duration) -> Result<(), BridgeError> {
        if self.cooled.load(Ordering::SeqCst) {
            return Err(BridgeError::RendererGone);
        }
        self.ensure_window().await?;
        tracing::info!(
            settle_ms = settle.as_millis() as u64,
            "the live bridge PoC warm-up: the hidden window is ready, holding for the page SDK to settle"
        );
        tokio::time::sleep(settle).await;
        Ok(())
    }
}

/// The hidden window's page (P5), overridable to the mock bridge page for
/// the dev-run verification (`LUMICATCH_MOCK_BRIDGE=1` wires the app to
/// serve it — the `LUMICATCH_LOGIN_URL` pattern).
pub fn bridge_page_url() -> Url {
    std::env::var("LUMICATCH_BRIDGE_URL")
        .ok()
        .and_then(|value| Url::parse(&value).ok())
        .unwrap_or_else(|| {
            Url::parse(DOUYIN_BRIDGE_PAGE_URL).expect("the constant bridge page URL parses")
        })
}

// ---------------------------------------------------------------------------
// The window's lifetime signal (the LoginWatch pattern)
// ---------------------------------------------------------------------------

/// The hidden bridge window's lifetime signal — [`crate::account::login`]'s
/// `LoginWatch` shape exactly: armed when the host opens the window,
/// marked closed by the window-event router (`CloseRequested` and
/// `Destroyed` both count), read without any event-loop round-trip (the
/// wry#583 discipline).
#[derive(Default)]
pub struct BridgeWatch {
    closed: Mutex<Option<Arc<AtomicBool>>>,
}

impl BridgeWatch {
    /// Arms the signal for the window being opened and returns it.
    pub fn arm(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        *self.closed.lock().expect("bridge watch lock") = Some(Arc::clone(&flag));
        flag
    }

    /// Marks the current window closed (the window-event router).
    pub fn mark_closed(&self) {
        if let Some(flag) = self.closed.lock().expect("bridge watch lock").as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// The armed flag, if any (a closed flag answers `true`).
    fn current(&self) -> Option<Arc<AtomicBool>> {
        self.closed.lock().expect("bridge watch lock").clone()
    }
}

/// Whether the hidden bridge window is currently open — the watch's live
/// flag, a registry-free read that never calls into the WebView event loop
/// (the LoginWatch discipline).
fn bridge_window_open<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    match app.try_state::<BridgeWatch>() {
        Some(watch) => watch
            .current()
            .map(|flag| !flag.load(Ordering::SeqCst))
            .unwrap_or(false),
        None => false,
    }
}

// ---------------------------------------------------------------------------
// The production host (the hidden WebView window)
// ---------------------------------------------------------------------------

/// The production host: the hidden bridge window behind the eval surface.
///
/// **wry#583 discipline** (login.rs's precedent): every WebView call rides
/// `spawn_blocking` + `tokio::time::timeout`; the eval callbacks run on
/// the WebView2 event-loop thread and only hand their string to a oneshot
/// channel — never a block, never a WebView call from the event loop.
///
/// **The shared inbox**: one `takeDone` poll drains the page's queue
/// **whole**, and the draining fetcher may not be the entry's owner (a
/// concurrent fetch's poll can drain a mate's settled entry) — so every
/// drained entry lands in the shared inbox and each collect answers with
/// the inbox's snapshot: any in-flight fetch finds its own entry no matter
/// who drained it (concurrent collects share, never steal).
struct WebViewPageHost<R: Runtime> {
    app: tauri::AppHandle<R>,
    /// The lane-resolved page URL (douyin's `/user/self`, or the mock
    /// lane's localhost page).
    page_url: Url,
    /// The probe's origin clause (the page URL's origin).
    page_origin: String,
    /// Serializes the open path: concurrent first fetches open once.
    open_gate: tokio::sync::Mutex<()>,
    /// Set once the hook self-reports on the page (the readiness
    /// authority); reset on close/reopen.
    ready: Arc<AtomicBool>,
    /// The drained-entries inbox (see the struct doc).
    inbox: Arc<Mutex<Vec<SettledJob>>>,
    /// The idle clock: every host call resets it (P8: 无桥请求 = no host
    /// activity).
    last_activity: Arc<Mutex<Instant>>,
    /// Whether the idle closer task has been spawned (once per host).
    closer_started: AtomicBool,
}

impl<R: Runtime> WebViewPageHost<R> {
    fn new(app: tauri::AppHandle<R>, page_url: Url) -> Self {
        let page_origin = page_url.origin().ascii_serialization();
        Self {
            app,
            page_url,
            page_origin,
            open_gate: tokio::sync::Mutex::new(()),
            ready: Arc::new(AtomicBool::new(false)),
            inbox: Arc::new(Mutex::new(Vec::new())),
            last_activity: Arc::new(Mutex::new(Instant::now())),
            closer_started: AtomicBool::new(false),
        }
    }

    /// The open window, or the gone-renderer signal.
    fn window(&self) -> Result<WebviewWindow<R>, BridgeError> {
        self.app
            .get_webview_window(BRIDGE_WINDOW_LABEL)
            .ok_or(BridgeError::RendererGone)
    }

    /// Resets the idle clock (every host call is bridge activity).
    fn note_activity(&self) {
        *self.last_activity.lock().expect("bridge activity clock") = Instant::now();
    }

    /// One `eval_with_callback` round-trip: the send (a dispatcher message)
    /// and the answer (the callback's string) are separately budgeted.
    async fn eval_json(&self, js: String) -> Result<String, BridgeError> {
        let window = self.window()?;
        // The unbounded channel's `send` borrows the sender, so the callback
        // stays an `Fn` (the tauri contract calls it per evaluation): it only
        // hands its string over — never blocks, never calls the WebView (the
        // wry#583 discipline).
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sent = tokio::time::timeout(
            EVAL_SEND_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                window.eval_with_callback(js, move |result| {
                    let _ = tx.send(result);
                })
            }),
        )
        .await
        .map_err(|_| BridgeError::Timeout)?
        .map_err(|_| BridgeError::RendererGone)?;
        sent.map_err(|_| BridgeError::RendererGone)?;
        match tokio::time::timeout(COLLECT_TIMEOUT, rx.recv()).await {
            // The callback never fires for a thrown script on Windows
            // (the tauri contract) — a missing hook surfaces as this
            // timeout's degrade, never a hang.
            Ok(Some(raw)) => Ok(raw),
            // The channel closed without a value: the callback's window
            // dropped before answering — the renderer is gone.
            Ok(None) => Err(BridgeError::RendererGone),
            Err(_) => Err(BridgeError::Timeout),
        }
    }

    /// The readiness probe: the hook's existence on the target origin.
    async fn probe_ready(&self) -> Result<bool, BridgeError> {
        let raw = self.eval_json(probe_script(&self.page_origin)).await?;
        let inner = unwrap_eval_string(&raw)?;
        serde_json::from_str::<bool>(&inner).map_err(|_| BridgeError::RendererGone)
    }

    /// Opens the hidden window (the lazy-open lane's open half): the
    /// builder (hidden, the §4.4 hook as the initialization script, the
    /// auxiliary page-load probe), the belt-and-suspenders navigation
    /// re-issue (login.rs's UX-R1-04 note), the watch's arm, and the idle
    /// closer's spawn — all inside the open budget.
    async fn open_window(&self) -> Result<(), BridgeError> {
        let app = self.app.clone();
        let page_url = self.page_url.clone();
        let opened = tokio::time::timeout(
            OPEN_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                let builder = WebviewWindowBuilder::new(
                    &app,
                    BRIDGE_WINDOW_LABEL,
                    tauri::WebviewUrl::External(page_url.clone()),
                )
                .title(BRIDGE_WINDOW_TITLE)
                // The hidden window (P5): it still navigates and runs
                // scripts — only its visibility is off.
                .visible(false)
                // The §4.4 hook — the same constant the mock bridge page
                // embeds (U19-A2's single source).
                .initialization_script(HOOK_SCRIPT)
                // The auxiliary navigation-health probe
                // (NavigationHealth's precedent): observation only —
                // readiness is the hook's own self-report (the eval
                // probe), never this event (§2d: a failed navigation
                // fires `Finished` too, so `on_page_load` can never be
                // the readiness authority).
                .on_page_load(|_window, payload| match payload.event() {
                    PageLoadEvent::Started => {
                        tracing::debug!(url = %payload.url(), "the bridge page navigation started")
                    }
                    PageLoadEvent::Finished => {
                        tracing::debug!(url = %payload.url(), "the bridge page navigation finished")
                    }
                });
                let window = builder.build()?;
                // UX-R1-04's belt-and-suspenders re-issue (login.rs's
                // own note): `build` returns before the startup
                // navigation commits — re-issue it; idempotent from
                // WebView2's side, and a failure here is the same class
                // as the builder's own navigation failing (warn, the
                // readiness probe still bounds the wait).
                if let Err(error) = window.navigate(page_url) {
                    tracing::warn!("re-issuing the bridge page navigation failed: {error}");
                }
                Ok::<(), tauri::Error>(())
            }),
        )
        .await;
        match opened {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => {
                tracing::warn!("opening the hidden bridge window failed: {error}");
                return Err(BridgeError::RendererGone);
            }
            Ok(Err(_joined)) => return Err(BridgeError::RendererGone),
            Err(_) => return Err(BridgeError::Timeout),
        }
        // The lifetime signal (the LoginWatch discipline): the
        // window-event router marks it closed on CloseRequested /
        // Destroyed.
        self.app.state::<BridgeWatch>().arm();
        self.ready.store(false, Ordering::SeqCst);
        self.spawn_idle_closer_once();
        tracing::info!(
            page = %self.page_url,
            "the hidden bridge window opened (lazy — the first bridge-verdict request)"
        );
        Ok(())
    }

    /// Spawns the idle closer once: every tick, an open window idle past
    /// the budget closes (P8) — the close mirrors `close_login_window`
    /// (a dispatcher message from async context), and the router's
    /// `Destroyed` event flips the watch flag the closer reads (the
    /// LoginWatch-shaped observation, never an event-loop round-trip).
    fn spawn_idle_closer_once(&self) {
        if self.closer_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = self.app.clone();
        let last_activity = Arc::clone(&self.last_activity);
        let ready = Arc::clone(&self.ready);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(IDLE_TICK).await;
                if !bridge_window_open(&app) {
                    continue;
                }
                let idle_for = last_activity
                    .lock()
                    .expect("bridge activity clock")
                    .elapsed();
                if !idle_should_close(true, idle_for, IDLE_CLOSE_BUDGET) {
                    continue;
                }
                if let Some(window) = app.get_webview_window(BRIDGE_WINDOW_LABEL) {
                    if let Err(error) = window.close() {
                        tracing::warn!("closing the idle bridge window failed: {error}");
                        continue;
                    }
                }
                ready.store(false, Ordering::SeqCst);
                tracing::info!(
                    idle_secs = IDLE_CLOSE_BUDGET.as_secs(),
                    "the bridge window closed after the idle budget (the next bridge request reopens it)"
                );
            }
        });
    }
}

#[async_trait]
impl<R: Runtime> BridgePageHost for WebViewPageHost<R> {
    async fn ensure_ready(&self) -> Result<(), BridgeError> {
        if bridge_window_open(&self.app) && self.ready.load(Ordering::SeqCst) {
            return Ok(());
        }
        // Serialize the open path: concurrent first fetches open once.
        let _gate = self.open_gate.lock().await;
        if bridge_window_open(&self.app) && self.ready.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.note_activity();
        if !bridge_window_open(&self.app) {
            self.open_window().await?;
        }
        // The readiness authority is the hook's own self-report (the eval
        // probe): probe on the cadence until it answers on the target
        // origin, or the readiness budget expires (D5's `PageLoadFailed`
        // — page failed to load / hook absent).
        let deadline = Instant::now() + READINESS_BUDGET;
        loop {
            self.note_activity();
            match self.probe_ready().await {
                Ok(true) => {
                    self.ready.store(true, Ordering::SeqCst);
                    return Ok(());
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::debug!(%error, "the bridge readiness probe has not answered yet")
                }
            }
            if Instant::now() >= deadline {
                return Err(BridgeError::PageLoadFailed);
            }
            tokio::time::sleep(PROBE_INTERVAL).await;
        }
    }

    async fn dispatch(&self, job: &BridgeJob) -> Result<(), BridgeError> {
        let js = exec_script(job);
        let window = self.window()?;
        self.note_activity();
        // A plain `eval` (fire-and-forget): the job id is Rust-side, and
        // the classic ExecuteScript would not await the fetch anyway.
        let sent = tokio::time::timeout(
            EVAL_SEND_TIMEOUT,
            tokio::task::spawn_blocking(move || window.eval(js)),
        )
        .await
        .map_err(|_| BridgeError::Timeout)?
        .map_err(|_| BridgeError::RendererGone)?;
        sent.map_err(|_| BridgeError::RendererGone)?;
        Ok(())
    }

    async fn collect(&self) -> Result<TakeDoneReport, BridgeError> {
        let raw = self.eval_json(TAKE_DONE_SCRIPT.to_owned()).await?;
        self.note_activity();
        let drained = parse_collect_result(&raw)?;
        // The shared inbox (the struct doc): a drain by one fetcher must
        // stay visible to the entry's own fetcher.
        let mut inbox = self.inbox.lock().expect("bridge inbox");
        merge_drained(&mut inbox, drained.done, INBOX_CAP);
        let done = inbox.clone();
        Ok(TakeDoneReport {
            done,
            running: drained.running,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::cookies::COOKIE_WHITELIST;
    use std::sync::atomic::AtomicUsize;

    // -----------------------------------------------------------------
    // The scripted host (U19-A3/A4's mock lane seam)
    // -----------------------------------------------------------------

    /// One scripted collect step.
    type Step = Result<TakeDoneReport, BridgeError>;

    /// The scripted window host: `ensure_ready` scripts open outcomes,
    /// the collect poll answers the script (the last step repeats; an
    /// empty script refuses like a gone window), and every host call is
    /// recorded.
    struct ScriptedHost {
        ready: Mutex<Result<(), BridgeError>>,
        steps: Mutex<Vec<Step>>,
        ensured: AtomicUsize,
        dispatched: Mutex<Vec<BridgeJob>>,
        polls: AtomicUsize,
    }

    impl ScriptedHost {
        fn ready() -> Self {
            Self {
                ready: Mutex::new(Ok(())),
                steps: Mutex::new(Vec::new()),
                ensured: AtomicUsize::new(0),
                dispatched: Mutex::new(Vec::new()),
                polls: AtomicUsize::new(0),
            }
        }

        fn failing(error: BridgeError) -> Self {
            Self {
                ready: Mutex::new(Err(error)),
                ..Self::ready()
            }
        }

        fn scripted(steps: Vec<Step>) -> Self {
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
            self.polls.fetch_add(1, Ordering::SeqCst);
            let mut steps = self.steps.lock().expect("collect script");
            match steps.len() {
                0 => Err(BridgeError::RendererGone),
                1 => steps[0].clone(),
                _ => steps.remove(0),
            }
        }
    }

    /// One settled entry step.
    fn settled(id: u64, state: &str, status: Option<u16>, body: Option<&str>) -> SettledJob {
        SettledJob {
            id,
            state: state.to_owned(),
            status,
            body: body.map(str::to_owned),
            error: None,
        }
    }

    /// One report step (empty by default).
    fn report(done: Vec<SettledJob>, running: u64) -> Step {
        Ok(TakeDoneReport { done, running })
    }

    /// A client over a scripted host with shrunk budgets (the paused
    /// clock drives the timeout suites). The host Arc stays shared so the
    /// assertions read its records.
    fn client_with(host: Arc<ScriptedHost>) -> BridgeWindowClient {
        let host: Arc<dyn BridgePageHost> = host;
        let mut client = BridgeWindowClient::new(host, Arc::new(BridgeProfileBook::default()));
        client.budgets = FetchBudgets {
            poll: Duration::from_millis(1),
            fetch: Duration::from_millis(5),
        };
        client
    }

    /// The lane's probe request (P4's 14th path, a real detail shape).
    fn detail_request() -> BridgeRequest {
        BridgeRequest::new(
            "/aweme/v1/web/aweme/detail/",
            BridgeMethod::Get,
            &[("aweme_id", "7350549646003625473"), ("aid", "6383")],
            &[],
        )
    }

    // -----------------------------------------------------------------
    // U19-A1: the profile-owner accounting (table-driven)
    // -----------------------------------------------------------------

    /// A logged-in session's header for one marker value.
    fn session_header(marker: &str) -> AdapterSession {
        AdapterSession::new(format!("sessionid={marker}; ttwid=t; UIFID_TEMP=u1"))
    }

    /// A landed login records the owner: the owner's own session matches
    /// (D1's arm), and the profile reads logged in.
    #[test]
    fn the_landed_owner_is_recorded_and_matched() {
        let book = BridgeProfileBook::default();
        assert_eq!(book.owner_account_id(), None, "no login has landed yet");
        book.record_landed_login("acc-1", Some("marker-a"));
        assert_eq!(book.owner_account_id().as_deref(), Some("acc-1"));
        let (owner, logged_in) = book.session_facts(Some(&session_header("marker-a")));
        assert!(owner, "the owner's own session must match (D1)");
        assert!(logged_in, "a landed login marks the profile logged in");
    }

    /// D2: another account's session (a different marker) never matches —
    /// the request degrades to the direct chain.
    #[test]
    fn a_non_owner_session_answers_the_d2_mismatch() {
        let book = BridgeProfileBook::default();
        book.record_landed_login("acc-1", Some("marker-a"));
        let (owner, logged_in) = book.session_facts(Some(&session_header("marker-b")));
        assert!(!owner, "a different account's session must not match (D2)");
        assert!(logged_in, "the profile itself stays logged in");
    }

    /// Unknown ownership never matches: no landed login, no session, or a
    /// session carrying no login marker — an unowned profile's cookies
    /// are nobody's to spend.
    #[test]
    fn an_unknown_owner_never_matches() {
        // No landed login at all.
        let book = BridgeProfileBook::default();
        let (owner, logged_in) = book.session_facts(Some(&session_header("marker-a")));
        assert!(!owner && !logged_in);
        // No session (anonymous — D3's arm reads has_session upstream).
        book.record_landed_login("acc-1", Some("marker-a"));
        let (owner, _) = book.session_facts(None);
        assert!(!owner, "an anonymous call never owns the profile");
        // A session with no login marker at all.
        let (owner, _) = book.session_facts(Some(&AdapterSession::new("ttwid=t")));
        assert!(!owner, "a session without a login marker never owns");
    }

    /// The `sessionid_ss` fallback: a session carrying only the second
    /// login-marker key still identifies the owner (the LOGIN_COOKIE_KEYS
    /// family).
    #[test]
    fn the_sessionid_ss_fallback_identifies_the_owner() {
        let book = BridgeProfileBook::default();
        book.record_landed_login("acc-1", Some("marker-a"));
        let session = AdapterSession::new("sessionid_ss=marker-a; ttwid=t".to_owned());
        let (owner, _) = book.session_facts(Some(&session));
        assert!(owner, "the sessionid_ss marker identifies the owner");
    }

    /// A later landed login re-points the owner (the last landed login
    /// owns the profile — 方案一's rule).
    #[test]
    fn a_later_landing_re_points_the_owner() {
        let book = BridgeProfileBook::default();
        book.record_landed_login("acc-1", Some("marker-a"));
        book.record_landed_login("acc-2", Some("marker-b"));
        let (first, _) = book.session_facts(Some(&session_header("marker-a")));
        let (second, _) = book.session_facts(Some(&session_header("marker-b")));
        assert!(!first, "the previous owner no longer matches");
        assert!(second, "the last landed login owns the profile");
    }

    /// U19-A1's paste row: the paste login's landing path
    /// (`complete_login` direct — the call `paste.rs` actually makes)
    /// never passes through the book's record point, so the ownership and
    /// the logged-in facts stay exactly where they were.
    #[test]
    fn the_paste_landing_path_leaves_the_book_untouched() {
        let book = BridgeProfileBook::default();
        book.record_landed_login("acc-1", Some("marker-a"));
        // The paste flow's own landing: `complete_login` directly,
        // sealing a different account's cookies into their own row.
        let store = Arc::new(crate::account::store::AccountStore::open_in_memory().expect("store"));
        let cipher = Arc::new(
            crate::account::crypto::AccountCipher::new(
                &crate::account::crypto::StaticKeyProvider::zero(),
            )
            .expect("cipher"),
        );
        let cookies = KeyCookies::from_pairs(
            COOKIE_WHITELIST
                .iter()
                .map(|name| (name.to_string(), format!("pasted-{name}"))),
        );
        crate::account::login::complete_login(&store, &cipher, "douyin", "douyin", &cookies)
            .expect("the paste landing stores its row");
        // The book is untouched: the WebView profile still serves acc-1,
        // and the pasted account's session does not own it (D2).
        let (owner, _) = book.session_facts(Some(&session_header("marker-a")));
        assert!(owner, "the WebView profile's owner is unchanged");
        let pasted = AdapterSession::new(cookies.to_cookie_header());
        let (owner, _) = book.session_facts(Some(&pasted));
        assert!(!owner, "the pasted account never owns the profile");
    }

    // -----------------------------------------------------------------
    // U19-A2/A3: the hook script + the wire faces
    // -----------------------------------------------------------------

    /// The §4.4 discipline, pinned on the script text itself: zero
    /// timers, no `window.fetch` patching, the idempotent guard, and all
    /// four methods (exec/takeDone/probe over the guarded singleton).
    #[test]
    fn the_hook_script_carries_the_section_4_4_discipline() {
        assert!(
            !HOOK_SCRIPT.contains("setTimeout") && !HOOK_SCRIPT.contains("setInterval"),
            "the hook must run zero timers (§4.4: the polling cadence is Rust-side)"
        );
        assert!(
            !HOOK_SCRIPT.contains("window.fetch =") && !HOOK_SCRIPT.contains("fetch ="),
            "the hook must not patch window.fetch (§4.4: the page's own fetch is borrowed, never replaced)"
        );
        assert!(HOOK_SCRIPT.contains("if (window.__lumiBridge) return;"));
        assert!(HOOK_SCRIPT.contains("exec: function (req)"));
        assert!(HOOK_SCRIPT.contains("takeDone: function ()"));
        assert!(HOOK_SCRIPT.contains("probe: function ()"));
        assert!(HOOK_SCRIPT.contains("return { done: out, running: pending.length };"));
    }

    /// The collect script is §4.4's exact text.
    #[test]
    fn the_take_done_script_is_the_design_text() {
        assert_eq!(
            TAKE_DONE_SCRIPT,
            "JSON.stringify(window.__lumiBridge.takeDone())"
        );
    }

    /// The probe checks the hook's existence **and** the page origin (the
    /// initialization script runs on about:blank too — a bare existence
    /// check would pass too early).
    #[test]
    fn the_probe_script_checks_the_hook_and_the_page_origin() {
        let script = probe_script("https://www.douyin.com");
        assert!(script.contains("!!window.__lumiBridge"));
        assert!(script.contains(r#"location.origin === "https://www.douyin.com""#));
    }

    /// The exec script embeds the job payload verbatim.
    #[test]
    fn the_exec_script_embeds_the_job_payload() {
        let request = BridgeRequest::new(
            "/aweme/v1/web/aweme/detail/",
            BridgeMethod::Get,
            &[("aweme_id", "7350549646003625473")],
            &[],
        );
        let job = BridgeJob::new(7, &request);
        let script = exec_script(&job);
        assert!(script.starts_with("window.__lumiBridge.exec({"));
        assert!(script.ends_with("})"));
        let payload = script
            .strip_prefix("window.__lumiBridge.exec(")
            .and_then(|rest| rest.strip_suffix(')'))
            .expect("the wrapper strips");
        let parsed: BridgeJob = serde_json::from_str(payload).expect("the payload parses back");
        assert_eq!(parsed, job);
    }

    /// §4.4's forwarding rule: the douyin origin + path + stripped query;
    /// no bare `?` on an empty query; the POST form body is urlencoded.
    #[test]
    fn the_forwarding_url_and_form_body_follow_section_4_4() {
        let get = BridgeRequest::new(
            "/aweme/v1/web/aweme/detail/",
            BridgeMethod::Get,
            &[("aweme_id", "7350549646003625473"), ("aid", "6383")],
            &[],
        );
        assert_eq!(
            bridge_url(&get),
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=7350549646003625473&aid=6383"
        );
        assert_eq!(form_body(&get), None);

        let empty = BridgeRequest::new("/aweme/v1/web/mix/list/", BridgeMethod::Get, &[], &[]);
        assert_eq!(
            bridge_url(&empty),
            "https://www.douyin.com/aweme/v1/web/mix/list/"
        );

        let post = BridgeRequest::new(
            "/aweme/v1/web/aweme/listcollection/",
            BridgeMethod::Post,
            &[("count", "20")],
            &[("collect_id", "7350549646003625473"), ("cursor", "0")],
        );
        let job = BridgeJob::new(0, &post);
        assert_eq!(job.method, BridgeMethod::Post);
        assert_eq!(
            job.form.as_deref(),
            Some("collect_id=7350549646003625473&cursor=0"),
            "the POST form body is the urlencoded pairs"
        );
        assert_eq!(
            job.url,
            "https://www.douyin.com/aweme/v1/web/aweme/listcollection/?count=20"
        );
    }

    /// The collect result unwrap: the classic ExecuteScript delivers the
    /// completion value JSON-encoded, so the report arrives inside one
    /// string literal — and a shape that is not the contract's is the
    /// RendererGone degrade, never a panic.
    #[test]
    fn parse_collect_result_unwraps_the_json_string_envelope() {
        let report = TakeDoneReport {
            done: vec![settled(3, "done", Some(200), Some(r#"{"status_code":0}"#))],
            running: 1,
        };
        let inner = serde_json::to_string(&report).expect("the report serializes");
        let raw = serde_json::to_string(&inner).expect("the envelope serializes");
        assert_eq!(
            parse_collect_result(&raw).expect("the report parses"),
            report
        );
        for malformed in ["", "\"", "not json"] {
            assert!(
                matches!(
                    parse_collect_result(malformed),
                    Err(BridgeError::RendererGone)
                ),
                "a malformed collect answer is the RendererGone degrade: {malformed:?}"
            );
        }
    }

    /// The settled-state table: `done` answers the status/body pair; a
    /// `net-error` takes the degrading Timeout bucket; anything else
    /// renders gone.
    #[test]
    fn settled_states_map_through_the_answer_table() {
        assert_eq!(
            settled(0, "done", Some(200), Some("body"))
                .into_answer()
                .expect("done answers"),
            BridgeAnswer {
                status: 200,
                body: "body".to_owned()
            }
        );
        assert_eq!(
            settled(0, "done", None, Some("body")).into_answer(),
            Err(BridgeError::RendererGone),
            "a malformed done entry renders gone"
        );
        assert_eq!(
            settled(0, "net-error", None, None).into_answer(),
            Err(BridgeError::Timeout),
            "a page fetch network failure takes the degrading Timeout bucket"
        );
        assert_eq!(
            settled(0, "weird", None, None).into_answer(),
            Err(BridgeError::RendererGone)
        );
    }

    // -----------------------------------------------------------------
    // U19-A3: the eval round-trip lane (the scripted-host seam)
    // -----------------------------------------------------------------

    /// The happy lane: one dispatch, the first poll still running, the
    /// second poll settles — the answer delivers (P17: the body
    /// verbatim), and the dispatch carries the §4.4 job (the douyin
    /// URL, the client's id sequence, GET with no form).
    #[tokio::test(start_paused = true)]
    async fn the_lane_dispatches_then_collects_the_settled_answer() {
        let host = Arc::new(ScriptedHost::scripted(vec![
            report(vec![], 1),
            report(
                vec![settled(0, "done", Some(200), Some(r#"{"status_code":0}"#))],
                0,
            ),
        ]));
        let client = client_with(Arc::clone(&host));
        let answer = client
            .fetch(detail_request())
            .await
            .expect("the lane delivers");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, r#"{"status_code":0}"#);
        let dispatched = host.dispatched();
        assert_eq!(dispatched.len(), 1, "exactly one dispatch");
        assert_eq!(dispatched[0].id, 0, "the id is Rust-side from the sequence");
        assert_eq!(
            dispatched[0].url,
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=7350549646003625473&aid=6383"
        );
        assert_eq!(dispatched[0].method, BridgeMethod::Get);
        assert_eq!(dispatched[0].form, None);
        assert_eq!(host.ensured(), 1, "the lazy open ran once");
    }

    /// The lane ignores other jobs' settled entries (concurrent fetches
    /// share the drain) until its own arrives.
    #[tokio::test(start_paused = true)]
    async fn the_lane_waits_for_its_own_job_entry() {
        let host = Arc::new(ScriptedHost::scripted(vec![
            report(vec![settled(99, "done", Some(200), Some("other"))], 2),
            report(vec![settled(0, "done", Some(200), Some("mine"))], 1),
        ]));
        let client = client_with(Arc::clone(&host));
        // This client's job id is 0 (its own sequence).
        let answer = client
            .fetch(detail_request())
            .await
            .expect("the lane delivers");
        assert_eq!(answer.body, "mine");
    }

    /// The fetch budget's expiry is the degrading Timeout (P8/P11's
    /// per-attempt bound): a job that never settles times out, and the
    /// paused clock drives the walk instantly.
    #[tokio::test(start_paused = true)]
    async fn a_never_settling_job_times_out() {
        let host = Arc::new(ScriptedHost::scripted(vec![report(vec![], 1)]));
        let client = client_with(Arc::clone(&host));
        let outcome = client.fetch(detail_request()).await;
        assert_eq!(outcome, Err(BridgeError::Timeout));
        assert_eq!(host.dispatched().len(), 1, "the job was dispatched");
    }

    /// A collect failure surfaces as the host's own error (a gone window
    /// mid-poll → RendererGone — D6's in-flight failure).
    #[tokio::test(start_paused = true)]
    async fn a_collect_failure_surfaces_as_the_host_error() {
        let host = Arc::new(ScriptedHost::scripted(vec![Err(BridgeError::RendererGone)]));
        let client = client_with(Arc::clone(&host));
        let outcome = client.fetch(detail_request()).await;
        assert_eq!(outcome, Err(BridgeError::RendererGone));
    }

    /// P8's 64 KiB cap, enforced at the port boundary: an over-cap request
    /// is refused **before** any window work (no open, no dispatch).
    #[tokio::test(start_paused = true)]
    async fn an_over_cap_request_is_refused_without_touching_the_host() {
        let host = Arc::new(ScriptedHost::ready());
        let client = client_with(Arc::clone(&host));
        let big = "x".repeat(crate::platform::douyin::bridge::REQUEST_BODY_CAP);
        let outcome = client
            .fetch(BridgeRequest::new(
                "/aweme/v1/web/aweme/detail/",
                BridgeMethod::Get,
                &[("blob", big.as_str())],
                &[],
            ))
            .await;
        assert_eq!(outcome, Err(BridgeError::RequestTooLarge));
        assert_eq!(
            host.ensured(),
            0,
            "a refused request never opens the window"
        );
        assert!(
            host.dispatched().is_empty(),
            "a refused request never dispatches"
        );
    }

    /// A non-whitelisted path is refused at the same boundary (P4 — the
    /// router's hard boundary, re-checked at the port).
    #[tokio::test(start_paused = true)]
    async fn a_non_whitelisted_request_is_refused_without_touching_the_host() {
        let host = Arc::new(ScriptedHost::ready());
        let client = client_with(Arc::clone(&host));
        let outcome = client
            .fetch(BridgeRequest::new(
                "/aweme/v1/web/aweme/collect/",
                BridgeMethod::Get,
                &[("sec_uid", "MS4wLjAB")],
                &[],
            ))
            .await;
        assert_eq!(outcome, Err(BridgeError::NotWhitelisted));
        assert_eq!(host.ensured(), 0);
        assert!(host.dispatched().is_empty());
    }

    /// D5's cooldown: an unusable window (open/load/hook failure) cools
    /// the bridge down for the rest of the run — the first fetch surfaces
    /// the failure, the facts answer unavailable, and the second fetch
    /// refuses without touching the host again.
    #[tokio::test(start_paused = true)]
    async fn an_unusable_window_cools_the_bridge_down_for_the_run() {
        let host = Arc::new(ScriptedHost::failing(BridgeError::PageLoadFailed));
        let client = client_with(Arc::clone(&host));
        let first = client.fetch(detail_request()).await;
        assert_eq!(first, Err(BridgeError::PageLoadFailed));
        let facts = client.route_facts(None);
        assert!(!facts.bridge_available, "D5's cooldown answers unavailable");
        let second = client.fetch(detail_request()).await;
        assert_eq!(
            second,
            Err(BridgeError::RendererGone),
            "the cooled bridge refuses like a gone window"
        );
        assert_eq!(host.ensured(), 1, "the cooled run never retries the open");
    }

    /// The client's facts come from the book (D1/D2) merged with the
    /// cooldown arm (D5): the owner's session answers owner+logged-in,
    /// another account's answers neither owner nor available-for-it.
    #[test]
    fn the_client_derives_its_facts_from_the_book() {
        let book = Arc::new(BridgeProfileBook::default());
        book.record_landed_login("acc-1", Some("marker-a"));
        let client = BridgeWindowClient::new(Arc::new(ScriptedHost::ready()), Arc::clone(&book));
        let facts = client.route_facts(Some(&session_header("marker-a")));
        assert!(facts.account_is_profile_owner);
        assert!(facts.profile_logged_in);
        assert!(facts.bridge_available);
        let facts = client.route_facts(Some(&session_header("marker-b")));
        assert!(!facts.account_is_profile_owner, "D2 for another account");
        assert!(facts.profile_logged_in);
    }

    // -----------------------------------------------------------------
    // The idle close + the inbox (pure tables)
    // -----------------------------------------------------------------

    /// P8's idle table: open + past budget → close; closed or under
    /// budget → keep.
    #[test]
    fn idle_should_close_pins_the_budget_boundary() {
        let budget = Duration::from_secs(120);
        assert!(!idle_should_close(true, Duration::from_secs(119), budget));
        assert!(idle_should_close(true, Duration::from_secs(120), budget));
        assert!(idle_should_close(true, Duration::from_secs(121), budget));
        assert!(!idle_should_close(false, Duration::from_secs(120), budget));
    }

    /// The inbox merge: drained entries accumulate (shared, not stolen)
    /// and the cap keeps the newest ones.
    #[test]
    fn merge_drained_shares_and_bounds_the_inbox() {
        let mut inbox = vec![settled(0, "done", Some(200), Some("a"))];
        merge_drained(
            &mut inbox,
            vec![settled(1, "done", Some(200), Some("b"))],
            INBOX_CAP,
        );
        assert_eq!(inbox.len(), 2, "a drain by any fetcher is visible to all");
        let excess: Vec<SettledJob> = (2..10)
            .map(|id| settled(id, "done", Some(200), Some("x")))
            .collect();
        merge_drained(&mut inbox, excess, 4);
        assert_eq!(inbox.len(), 4, "the cap bounds the inbox");
        assert_eq!(inbox.last().expect("non-empty").id, 9, "the newest stay");
    }
}
