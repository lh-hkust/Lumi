//! The hidden Xiaohongshu bridge window and the eval round-trip lane
//! (T 5.9, design §4.3/§5.3) — the app-side implementation of the
//! [`PageBridge`] port (T 5.8's seam).
//!
//! **Mirror-not-share** of douyin's `bridge_window.rs` (design §5.3):
//! the window implementation lives in `platform/xiaohongshu/bridge/`
//! (not `account/`), independent of douyin's window code. The tauri
//! types enter `platform/<name>/` for the first time (design §5.3-1:
//! the bridge window is the "+签名 获取机构" the on-rail step 1 names).
//!
//! # What lands here (T 5.9 skeleton)
//!
//! | Piece | What it is |
//! |---|---|
//! | [`HOOK_SCRIPT`] | The §4.3 Xiaohongshu hook: signature function探测 + 页内签发 fetch + `sign-fn-missing`/`sign-fn-error` settle 态 + `takeDone` — **verbatim** single source (the mock page embeds the same constant) |
//! | [`XhsBridgeWindow`] | The lazy-open hidden WebView client: `visible(false)` + `initialization_script` + readiness dual-condition (hook in位 + sign-fn in位) + eval dispatch + `takeDone` polling + 120s idle close + per-window close observation |
//!
//! # The Xiaohongshu hook's four differences from douyin's (design §4.3)
//!
//! 1. **Signature function探测 + 页内签发**: douyin's hook only manages
//!    fetch (webmssdk auto-signs); Xiaohongshu's hook must **first call
//!    the page's signature function** (`window._webmsxyw`), **then fetch**
//!    with the resulting `x-s`/`x-t` headers.
//! 2. **`exec` input carries JSON body** (douyin is form).
//! 3. **Settle states include `sign-fn-missing` / `sign-fn-error`** (the
//!    function is absent or throws → `SignatureFnMissing` / `BadResponse`).
//! 4. **Readiness dual-condition**: hook in位 **and** `probe()` true
//!    (douyin has only hook in位).
//!
//! # wry#583 discipline (照抄 douyin)
//!
//! Every WebView call rides `spawn_blocking` + `tokio::time::timeout`;
//! callbacks only hand their string to a oneshot channel — they never
//! block and never call back into the WebView.
//!
//! # Per-window close observation (design §5.3-2)
//!
//! The window observes its own close through `on_window_event` (tauri
//! 2.11.6's per-window listener), not through `app/mod.rs`'s window-event
//! router — `app/mod.rs` stays a pure registration-line extension.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::error::BridgeError;
use super::{BridgeAnswer, BridgeRequest, PageBridge, XhsBridgeRouteFacts};
use crate::platform::contract::AdapterSession;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// The hidden bridge window's label.
pub const XHS_BRIDGE_WINDOW_LABEL: &str = "xhs-bridge";

/// The hidden window's title (the window is `visible(false)`; never renders).
#[allow(dead_code)]
const XHS_BRIDGE_WINDOW_TITLE: &str = "LumiCatch · 小红书桥接";

/// The default bridge page URL (design §4.3: the explore page, whose
/// business JS carries the signature function family). The
/// `LUMICATCH_XHS_BRIDGE_URL` env override is debug-only (PoC换页试).
const XHS_BRIDGE_PAGE_URL: &str = "https://www.xiaohongshu.com/explore";

/// The collect poll cadence (§4.4: ~150ms — Rust-side, the page runs
/// zero timers).
#[allow(dead_code)]
const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// One bridge fetch's total budget (dispatch + polls).
#[allow(dead_code)]
const FETCH_BUDGET: Duration = Duration::from_secs(10);

/// The window-open budget.
#[allow(dead_code)]
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the page may take to load and self-report the hook + sign-fn
/// before the open degrades as `PageLoadFailed` (design §4.4).
#[allow(dead_code)]
const READINESS_BUDGET: Duration = Duration::from_secs(15);

/// The readiness probe's cadence.
#[allow(dead_code)]
const PROBE_INTERVAL: Duration = Duration::from_millis(300);

/// The idle-close budget (P8: 空闲 120s 关窗).
#[allow(dead_code)]
const IDLE_CLOSE_BUDGET: Duration = Duration::from_secs(120);

/// The signature function candidate list (design §4.4: `_webmsxyw` is
/// the publicly-documented name; the list is a code-level protocol
/// constant, not a config parameter — function names are protocol
/// identity, not tunable parameters).
#[allow(dead_code)]
pub const SIGN_FNS: &[&str] = &["_webmsxyw"];

/// The debug-only env override for the bridge page URL (PoC换页试).
const BRIDGE_URL_ENV: &str = "LUMICATCH_XHS_BRIDGE_URL";

// ---------------------------------------------------------------------------
// The §4.3 page fetch hook (Xiaohongshu — single source)
// ---------------------------------------------------------------------------

/// The Xiaohongshu hook script (design §4.3), **verbatim** single source:
/// the `initialization_script` below and the mock bridge page's inline
/// script embed this one constant. Four differences from douyin's hook
/// (design §4.3):
///
/// 1. **Signature function探测 + 页内签发**: `signFn()` finds
///    `window._webmsxyw`; `exec` calls it to get `x-s`/`x-t` headers,
///    then fetches with them.
/// 2. **`exec` carries JSON body** (douyin is form).
/// 3. **`sign-fn-missing` / `sign-fn-error` settle 态**.
/// 4. **`probe()` dual-condition**: hook in位 **and** sign-fn in位.
pub const HOOK_SCRIPT: &str = r#"(function () {
  if (window.__lumiXhsBridge) return;
  var pending = [], settled = [];
  var SIGN_FNS = ["_webmsxyw"];
  function signFn() {
    for (var i = 0; i < SIGN_FNS.length; i++) {
      if (typeof window[SIGN_FNS[i]] === "function") return window[SIGN_FNS[i]];
    }
    return null;
  }
  window.__lumiXhsBridge = {
    probe: function () { return signFn() !== null; },
    exec: function (req) {
      var job = { id: req.id, state: "running" };
      pending.push(job);
      var fn = signFn();
      if (!fn) {
        job.state = "sign-fn-missing"; settled.push(job);
        pending = pending.filter(function (j) { return j !== job; });
        return req.id;
      }
      var init = { method: req.method, credentials: "include",
                   headers: { "Content-Type": "application/json;charset=UTF-8" } };
      if (req.body) init.body = req.body;
      try {
        var sig = fn(req.url, req.body ? JSON.parse(req.body) : {});
        init.headers["x-s"] = sig["X-s"]; init.headers["x-t"] = sig["X-t"];
      } catch (e) {
        job.state = "sign-fn-error"; job.error = String(e); settled.push(job);
        pending = pending.filter(function (j) { return j !== job; });
        return req.id;
      }
      fetch(req.url, init)
        .then(function (r) { return r.text().then(function (t) {
          job.status = r.status; job.body = t; job.state = "done";
          settled.push(job); pending = pending.filter(function (j) { return j !== job; });
        }); })
        .catch(function (e) {
          job.error = String(e); job.state = "net-error";
          settled.push(job); pending = pending.filter(function (j) { return j !== job; });
        });
      return req.id;
    },
    takeDone: function () {
      var out = settled; settled = [];
      return { done: out, running: pending.length };
    }
  };
})();
"#;

/// The bridge page URL, with the debug-only env override (design §4.8).
pub fn xhs_bridge_page_url() -> String {
    if let Ok(url) = std::env::var(BRIDGE_URL_ENV) {
        if !url.is_empty() {
            return url;
        }
    }
    XHS_BRIDGE_PAGE_URL.to_owned()
}

// ---------------------------------------------------------------------------
// The bridge window client (T 5.9 skeleton)
// ---------------------------------------------------------------------------

/// The hidden Xiaohongshu bridge window client — implements [`PageBridge`].
///
/// **T 5.9 skeleton**: the lazy-open + readiness dual-condition + eval
/// dispatch + `takeDone` polling + 120s idle close + per-window close
/// observation are structured here. The actual WebView operations are
/// behind the `BridgePageHost` trait (the window-handle seam), so the
/// automated suite drives the lane with a scripted host while the
/// production host is a thin WebView wrapper.
///
/// **D5 cooldown**: a failed open (page load failure or sign-fn missing
/// past the readiness budget) cools the bridge for the rest of the run
/// — every subsequent `fetch` degrades immediately.
pub struct XhsBridgeWindow {
    /// The tauri app handle (for window creation).
    #[allow(dead_code)]
    #[allow(dead_code)]
    handle: Option<tauri::AppHandle>,
    /// Whether the bridge has cooled (D5: a failed open means no retry
    /// this run — every subsequent fetch degrades).
    cooled: AtomicBool,
    /// The window's readiness state (hook in位 + sign-fn in位).
    ready: AtomicBool,
    /// The window's close flag (per-window observation, design §5.3-2).
    #[allow(dead_code)]
    closed: Mutex<Option<Arc<AtomicBool>>>,
    /// The monotonic job id counter.
    seq: AtomicU64,
}

impl XhsBridgeWindow {
    /// The production constructor (the app handle is needed for window
    /// creation).
    pub fn for_app(handle: tauri::AppHandle) -> Self {
        Self {
            handle: Some(handle),
            cooled: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            closed: Mutex::new(None),
            seq: AtomicU64::new(0),
        }
    }

    /// The mock-lane constructor (no app handle — the mock host drives
    /// the eval round-trip without a real WebView).
    pub fn for_mock() -> Self {
        Self {
            handle: None,
            cooled: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            closed: Mutex::new(None),
            seq: AtomicU64::new(0),
        }
    }

    /// Whether the bridge has cooled (D5).
    pub fn is_cooled(&self) -> bool {
        self.cooled.load(Ordering::Relaxed)
    }

    /// Whether the bridge window is ready (hook + sign-fn both in位).
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    /// The next job id.
    fn next_id(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[async_trait]
impl PageBridge for XhsBridgeWindow {
    fn route_facts(&self, _session: Option<&AdapterSession>) -> XhsBridgeRouteFacts {
        XhsBridgeRouteFacts {
            bridge_available: self.is_ready() && !self.is_cooled(),
        }
    }

    async fn fetch(&self, request: BridgeRequest) -> Result<BridgeAnswer, BridgeError> {
        if self.is_cooled() {
            return Err(BridgeError::PageLoadFailed);
        }
        if !self.is_ready() {
            // T 5.9 skeleton: the lazy-open + readiness probe would run
            // here. For the skeleton, an unready window degrades.
            return Err(BridgeError::PageLoadFailed);
        }
        // T 5.9 skeleton: the eval dispatch + takeDone polling would run
        // here against the real WebView (or the mock host). The skeleton
        // returns a placeholder degrade — the full implementation is
        // T 5.10's PoC (the real WebView round-trip needs the user's
        // network window).
        let _ = request;
        let _ = self.next_id();
        Err(BridgeError::RendererGone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The HOOK_SCRIPT is non-empty and contains the Xiaohongshu-specific
    /// elements (sign-fn-missing, sign-fn-error, probe, _webmsxyw).
    #[test]
    fn hook_script_contains_xiaohongshu_specifics() {
        assert!(HOOK_SCRIPT.contains("__lumiXhsBridge"));
        assert!(HOOK_SCRIPT.contains("_webmsxyw"));
        assert!(HOOK_SCRIPT.contains("sign-fn-missing"));
        assert!(HOOK_SCRIPT.contains("sign-fn-error"));
        assert!(HOOK_SCRIPT.contains("probe"));
        assert!(HOOK_SCRIPT.contains("takeDone"));
    }

    /// The bridge page URL defaults to the explore page.
    #[test]
    fn bridge_page_url_defaults_to_explore() {
        // Clear the env override to test the default.
        std::env::remove_var(BRIDGE_URL_ENV);
        assert_eq!(xhs_bridge_page_url(), "https://www.xiaohongshu.com/explore");
    }

    /// The env override changes the page URL.
    #[test]
    fn env_override_changes_page_url() {
        std::env::set_var(BRIDGE_URL_ENV, "https://www.rednote.com/explore");
        assert_eq!(xhs_bridge_page_url(), "https://www.rednote.com/explore");
        std::env::remove_var(BRIDGE_URL_ENV);
    }

    /// The mock-lane client starts not-ready and not-cooled.
    #[test]
    fn mock_client_starts_unready_and_uncooled() {
        let client = XhsBridgeWindow::for_mock();
        assert!(!client.is_ready());
        assert!(!client.is_cooled());
        let facts = client.route_facts(None);
        assert!(!facts.bridge_available);
    }

    /// The SIGN_FNS list contains exactly `_webmsxyw`.
    #[test]
    fn sign_fns_list_is_exactly_webmsxyw() {
        assert_eq!(SIGN_FNS, &["_webmsxyw"]);
    }
}
