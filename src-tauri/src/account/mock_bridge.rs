//! The mock bridge page (T U.19; design §5.3 — the `mock_login.rs` lane
//! pattern, the same hand-rolled loopback HTTP): a localhost page whose
//! inline script embeds the **same §4.4 hook constant** the hidden
//! window's `initialization_script` injects (U19-A2's single source),
//! plus the record/replay wrapper — the mock's `exec` records every
//! dispatched job into a server-readable ledger and replays the scripted
//! answers, so the dev run walks the **real** WebView + the real
//! `initialization_script` + the real eval round-trip with zero
//! platform traffic (§5.3's whole point).
//!
//! Two consumers:
//!
//! * the **dev run** (`tauri dev` with `LUMICATCH_MOCK_BRIDGE=1`, debug
//!   builds only — the wiring in `app::init_engine_state`): the app
//!   serves this page and points the hidden bridge window at it, so the
//!   bridge lane (lazy open → hook readiness → dispatch → collect) runs
//!   end to end against the mock page's same-contract `__lumiBridge`
//!   (the H1 evidence walk — the recorded ledger is the server-side half
//!   of the log);
//! * the **automated suite** (this module's tests): the record/replay
//!   contract pinned over the loopback wire with zero WebView (the same
//!   relationship `mock_login`'s tests hold to its page).
//!
//! The replay answers come from the scripted queue
//! ([`MockBridgeState::script`]); an empty queue answers the canary —
//! the committed detail fixture body (the same body the T 1.4 offline
//! suite proves the meta chain parses), so the dev run's canary collect
//! lands a real `WorkMeta` end to end.
//!
//! Debug-only with the listener it rides: release builds never serve
//! this page at all.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::account::bridge_window::HOOK_SCRIPT;
use crate::platform::douyin::bridge::BridgeAnswer;

/// The mock's record/replay route (the page's wrapped `exec` POSTs every
/// dispatched job here; the server records it and answers the replay).
const MOCK_EXEC_ROUTE: &str = "/__lumi/mock/exec";

/// The canary answer an empty script queue replays (the dev lane's
/// detail canary): the committed detail fixture body — the same body the
/// T 1.4 offline suite proves the meta chain parses — so the dev run's
/// whitelisted canary request lands a real `WorkMeta` end to end.
const CANARY_DETAIL_BODY: &str =
    include_str!("../../tests/fixtures/douyin/detail_video_clean.json");

/// The wrapper the mock page appends after the hook constant: it takes
/// over `exec`/`takeDone` with the **same wire contract** (§4.4's
/// shapes) while swapping the execution — record every dispatched job
/// to the server's ledger, replay the server's scripted answer — instead
/// of the page's real signed fetch (which would be real platform
/// traffic). `probe` (and the idempotent guard) stay the hook's own.
const MOCK_WRAPPER_SCRIPT: &str = r#"(function () {
  if (!window.__lumiBridge || window.__lumiBridge.__lumiMock) return;
  var settled = [], pending = 0;
  window.__lumiBridge.__lumiMock = true;
  window.__lumiBridge.exec = function (req) {
    pending += 1;
    fetch('/__lumi/mock/exec', {
      method: 'POST',
      credentials: 'include',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(req)
    })
      .then(function (r) { return r.text().then(function (t) {
        var answer = JSON.parse(t);
        settled.push({ id: req.id, state: 'done', status: answer.status, body: answer.body });
        pending -= 1;
      }); })
      .catch(function (e) {
        settled.push({ id: req.id, state: 'net-error', error: String(e && e.message || e) });
        pending -= 1;
      });
    return req.id;
  };
  window.__lumiBridge.takeDone = function () {
    var out = settled; settled = [];
    return { done: out, running: pending };
  };
})();
"#;

/// One recorded dispatched job (the ledger's entry — the exact wire shape
/// the page's `exec` received, the dev evidence the server side keeps).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct RecordedBridgeJob {
    /// The Rust-side job id.
    pub id: u64,
    /// The forwarded URL (`https://www.douyin.com<path>?<query>` — the
    /// real douyin form even on the mock lane: the record is the
    /// evidence the forwarding rule ran).
    pub url: String,
    /// GET or POST (the wire's upper-case spelling).
    pub method: String,
    /// The urlencoded form body (POST only).
    #[serde(default)]
    pub form: Option<String>,
}

/// The mock page's server-side state: the record/replay dual mode — the
/// ledger every dispatched job lands in (record) and the scripted
/// answer queue the route replays (replay).
#[derive(Default)]
pub struct MockBridgeState {
    inner: Mutex<MockBridgeInner>,
}

#[derive(Default)]
struct MockBridgeInner {
    recorded: Vec<RecordedBridgeJob>,
    answers: VecDeque<BridgeAnswer>,
}

impl MockBridgeState {
    /// Scripts one replay answer (the next dispatched job's answer).
    pub fn script(&self, answer: BridgeAnswer) {
        self.inner
            .lock()
            .expect("mock bridge state")
            .answers
            .push_back(answer);
    }

    /// The recorded ledger, in arrival order (the dev lane's evidence and
    /// the tests' record-mode assertion).
    pub fn recorded(&self) -> Vec<RecordedBridgeJob> {
        self.inner
            .lock()
            .expect("mock bridge state")
            .recorded
            .clone()
    }

    /// Records one job and answers it (the route's whole behavior):
    /// the scripted queue's next answer, or the canary when empty.
    fn record_and_answer(&self, job: RecordedBridgeJob) -> BridgeAnswer {
        let mut inner = self.inner.lock().expect("mock bridge state");
        inner.recorded.push(job);
        inner.answers.pop_front().unwrap_or_else(canary_answer)
    }
}

/// The canary answer (an empty script queue's replay).
fn canary_answer() -> BridgeAnswer {
    BridgeAnswer {
        status: 200,
        body: CANARY_DETAIL_BODY.to_owned(),
    }
}

/// The mock page's HTML body: the §4.4 hook constant **verbatim** (the
/// same constant the hidden window's `initialization_script` injects —
/// U19-A2's single source; even without the injection the page defines
/// the hook itself) plus the record/replay wrapper.
fn page_body() -> String {
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\">\
<title>Mock bridge page</title></head>\n\
<body style=\"font-family: system-ui; padding: 2rem\">\n\
<h1>Mock bridge page</h1>\n\
<p>The §4.4 hook (the same constant the hidden window injects), plus the record/replay wrapper.</p>\n\
<script>\n{HOOK_SCRIPT}</script>\n\
<script>\n{MOCK_WRAPPER_SCRIPT}</script>\n\
</body></html>\n"
    )
}

/// Serves one connection: the page on `GET /`, the record/replay route on
/// `POST` to the mock route, 404 for anything else.
async fn serve_connection(mut stream: TcpStream, state: Arc<MockBridgeState>) {
    let Some((head, body)) = read_request(&mut stream).await else {
        return;
    };
    let request_line = head.lines().next().unwrap_or_default().to_owned();
    // `GET <target> HTTP/1.1` — split off the method, then the version.
    let Some((method, rest)) = request_line.split_once(' ') else {
        return;
    };
    let target = rest.split_whitespace().next().unwrap_or(rest);
    let path = target.split('?').next().unwrap_or(target);
    let response = match (method, path) {
        ("GET", "/") => {
            let body = page_body();
            http_response(200, "text/html; charset=utf-8", body.as_bytes())
        }
        ("POST", MOCK_EXEC_ROUTE) => {
            let job: RecordedBridgeJob = match serde_json::from_slice(&body) {
                Ok(job) => job,
                Err(error) => {
                    // A body outside the contract is a page-side bug worth
                    // the log line; the route still answers (the page's
                    // wrapper settles whatever it parses).
                    tracing::warn!("the mock bridge route received an unparseable job: {error}");
                    return;
                }
            };
            tracing::info!(
                job = job.id,
                url = %job.url,
                "the mock bridge page recorded a dispatched job"
            );
            let answer = state.record_and_answer(job);
            let body = serde_json::to_string(&answer).expect("the answer serializes");
            http_response(200, "application/json", body.as_bytes())
        }
        _ => http_response(404, "text/plain", b"not found"),
    };
    let _ = stream.write_all(&response).await;
    let _ = stream.shutdown().await;
}

/// Reads one request (head + Content-Length body) off the stream — the
/// mock's jobs POST a JSON body, so this reads past the head the way
/// `mock_login`'s single-shot read never needs to.
async fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(head_end) = find_head_end(&buffer) else {
            if buffer.len() > 256 * 1024 {
                return None;
            }
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
        let length: usize = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0);
        // The port's own 64 KiB cap bounds the request face; the server
        // keeps a defensive ceiling above it and refuses anything larger.
        if length > 256 * 1024 {
            return None;
        }
        let body_start = head_end + 4;
        if buffer.len() >= body_start + length {
            return Some((head, buffer[body_start..body_start + length].to_vec()));
        }
        if buffer.len() > 256 * 1024 {
            return None;
        }
    }
}

/// Finds the `\r\n\r\n` head terminator.
fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Builds one raw HTTP/1.1 response.
fn http_response(status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    head.extend_from_slice(body);
    head
}

/// Serves the mock bridge page on `listener` until the process ends.
/// Returns the bound address and the shared record/replay state.
pub async fn serve(listener: TcpListener) -> (SocketAddr, Arc<MockBridgeState>) {
    let addr = listener
        .local_addr()
        .expect("the listener is bound, so its address is known");
    let state = Arc::new(MockBridgeState::default());
    let serve_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => continue,
            };
            let state = Arc::clone(&serve_state);
            tokio::spawn(serve_connection(stream, state));
        }
    });
    (addr, state)
}

/// Spawns the mock bridge page on an ephemeral loopback port and returns
/// its URL — the dev-run verification hook (`LUMICATCH_MOCK_BRIDGE=1`,
/// debug builds only; see `app::init_engine_state`), the
/// `start_mock_login_page` pattern.
///
/// Not registered in release builds: a debug-only path with no
/// production effect.
pub async fn start_mock_bridge_page() -> Option<url::Url> {
    if std::env::var("LUMICATCH_MOCK_BRIDGE").ok().as_deref() != Some("1") {
        return None;
    }
    // AGENTS.md: "use localhost, not 127.0.0.1" — the hidden WebView
    // loads this URL, so it must be `localhost` (a machine proxy may
    // intercept loopback IP requests).
    let listener = tokio::net::TcpListener::bind("localhost:0")
        .await
        .expect("the mock bridge page binds an ephemeral loopback port");
    let port = listener
        .local_addr()
        .expect("the listener is bound, so its address is known")
        .port();
    let (addr, _state) = serve(listener).await;
    let _ = addr;
    url::Url::parse(&format!("http://localhost:{port}/")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U19-A2: the page embeds the §4.4 hook constant **verbatim** — the
    /// same constant the hidden window's `initialization_script`
    /// injects, so the two lanes cannot drift and the page's hook is the
    /// design text itself.
    #[test]
    fn the_page_embeds_the_hook_script_verbatim() {
        let page = page_body();
        assert!(
            page.contains(HOOK_SCRIPT),
            "the mock page must embed the hook constant verbatim"
        );
    }

    /// The wrapper keeps the §4.4 wire contract: it takes over
    /// `exec`/`takeDone` with the same shapes (the settle entry's fields,
    /// the report's `{done, running}` form), and leaves the hook's
    /// idempotent guard alone (the injection re-runs on every
    /// navigation; the wrapper's own guard is the second line of
    /// defense).
    #[test]
    fn the_wrapper_keeps_the_exec_takedone_contract() {
        let page = page_body();
        assert!(page.contains("window.__lumiBridge.exec = function (req) {"));
        assert!(page.contains("window.__lumiBridge.takeDone = function () {"));
        assert!(page.contains("return { done: out, running: pending };"));
        assert!(page.contains("settled.push({ id: req.id, state: 'done', status: answer.status, body: answer.body });"));
        assert!(
            page.contains("window.__lumiBridge.__lumiMock = true;"),
            "the wrapper guards its own double-apply"
        );
    }

    /// The record/replay route over the loopback wire (the automated
    /// suite's half of the mock lane, `mock_login`'s tests pattern): a
    /// POSTed job lands in the ledger and the scripted answer replays;
    /// an empty queue answers the canary.
    #[tokio::test]
    async fn the_mock_route_records_and_replays() {
        let listener = tokio::net::TcpListener::bind("localhost:0")
            .await
            .expect("the mock route binds");
        let (addr, state) = serve(listener).await;

        state.script(BridgeAnswer {
            status: 200,
            body: r#"{"status_code":0}"#.to_owned(),
        });
        let job = r#"{"id":7,"url":"https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=7350549646003625473","method":"GET"}"#;
        let answer = post_job(addr.to_string(), job).await;
        assert!(
            answer.contains(r#""status":200,"#),
            "the scripted status replays"
        );
        assert!(
            answer.contains(r#""body":"{\"status_code\":0}""#),
            "the scripted body replays"
        );
        let recorded = state.recorded();
        assert_eq!(recorded.len(), 1, "the job landed in the ledger");
        assert_eq!(recorded[0].id, 7);
        assert_eq!(
            recorded[0].url,
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?aweme_id=7350549646003625473"
        );
        assert_eq!(recorded[0].method, "GET");

        // An empty queue answers the canary.
        let answer = post_job(
            addr.to_string(),
            r#"{"id":8,"url":"https://www.douyin.com/aweme/v1/web/aweme/post/","method":"GET"}"#,
        )
        .await;
        assert!(answer.contains("\"status\":200"));
        assert!(
            answer.contains("aweme_detail"),
            "the canary answers the detail fixture body"
        );
        assert_eq!(state.recorded().len(), 2);
    }

    /// The page route over the loopback wire: the served body carries the
    /// hook constant.
    #[tokio::test]
    async fn the_served_page_carries_the_hook_constant() {
        let listener = tokio::net::TcpListener::bind("localhost:0")
            .await
            .expect("the page binds");
        let (addr, _state) = serve(listener).await;
        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .expect("connects");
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
            .expect("the page arrives");
        let text = String::from_utf8_lossy(&raw);
        assert!(text.starts_with("HTTP/1.1 200"));
        assert!(
            text.contains("if (window.__lumiBridge) return;"),
            "the served page carries the hook"
        );
    }

    /// POSTs one job to the mock route and returns the raw response
    /// text.
    async fn post_job(addr: String, job: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(&addr)
            .await
            .expect("connects");
        stream
            .write_all(
                format!(
                    "POST {MOCK_EXEC_ROUTE} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{job}",
                    job.len()
                )
                .as_bytes(),
            )
            .await
            .expect("the POST is written");
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .expect("the answer arrives");
        String::from_utf8_lossy(&raw).into_owned()
    }
}
