//! The in-process page-bridge port (T 5.8, design §4.2/§4.3/§4.6) —
//! the async seam that the route seam in `meta.rs` calls.
//!
//! # The port and the default
//!
//! [`PageBridge`] is the platform router's seam: the platform layer
//! defines and calls it; the implementer lives app-side (T 5.9's
//! `window.rs` or a mock). One method, data-in/data-out:
//!
//! - [`PageBridge::fetch`] — one page-signed fetch (P5/P9): the request
//!   goes in (P4/P8-validated), the page's answer — the HTTP status plus
//!   the raw body text — comes back (P7: precision lives in the text).
//!
//! [`NoBridge`] is the default: no window, no hook — every fetch is
//! refused with [`BridgeError::RendererGone`]: the degrade-to-wall signal
//! is structural, never a runtime coincidence.
//!
//! # The client-side lane
//!
//! [`send_bridged`] drives one request through the port — the retry
//! ladder (P11 adapted: 406 = `SignatureRejected` terminal, 403/429 =
//! `Forbidden` terminal, 5xx/empty-200 = shared 1/2/5s ×3), the body
//! gates (P12's object normalization), and the error classification.
//! The lane adds no policy of its own: every decision routes through
//! the skeleton's tables.
//!
//! **No login check** (design §4.5): the anonymous bridge has no login
//! concept — a delivered body that looks like a login gate is
//! `SignFailure` (X7), never `LoginExpired`.
//!
//! Zero WebView discipline: no tauri/wry types, no windows, no eval —
//! the T 5.9 client implements the port; the suites drive it with
//! scripted-answer mocks.

use async_trait::async_trait;

use super::error::BridgeError;
use super::numbers::normalize_body;
use super::retry::{RetryLadder, RetryStep};
use super::{BridgeAnswer, BridgeRequest};
use crate::platform::contract::AdapterError;
use crate::platform::xiaohongshu::PLATFORM;

/// The routing facts the port owns (§4.6's X4 arm: the window's liveness
/// and signature-function readiness). The default is the [`NoBridge`]
/// shape — `bridge_available` false, so every gathered verdict is a
/// wall-lane verdict.
///
/// **No ownership or login fields** (design §4.5): unlike douyin's
/// `BridgeRouteFacts`, Xiaohongshu's bridge has no profile book and no
/// login marker — the anonymous lane needs neither. The only fact is
/// the window's liveness (which includes the signature-function
/// readiness — T 5.9's dual condition).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XhsBridgeRouteFacts {
    /// X4: whether the bridge window is alive with its hook present
    /// **and** the signature function in position (T 5.9's dual
    /// readiness condition — hook in位 ≠ sign-fn in位). A window that
    /// failed to open, failed to load, lacks the hook, or whose
    /// signature function is not yet found is never routed to.
    pub bridge_available: bool,
}

/// The in-process page-bridge port (design §4.2): the platform router's
/// seam. The router seam (`meta`'s `web_answer` call site, §4.6) gathers
/// the facts once per call, runs the pure [`xhs_bridge_route`](super::xhs_bridge_route)
/// matrix on them, and — only on the `Bridge` verdict — hands the
/// request to [`fetch`](Self::fetch).
#[async_trait]
pub trait PageBridge: Send + Sync {
    /// The routing facts for one request's session context. Called once
    /// per platform entry, before any routing decision.
    fn route_facts(
        &self,
        session: Option<&crate::platform::contract::AdapterSession>,
    ) -> XhsBridgeRouteFacts;

    /// One page-signed fetch through the hidden window's page (P5/P9):
    /// the request — P4/P8-validated — goes in; the page's answer — the
    /// HTTP status plus the raw body text (P7: precision lives in the
    /// text) — comes back.
    async fn fetch(&self, request: BridgeRequest) -> Result<BridgeAnswer, BridgeError>;
}

/// The un-injected bridge (design §4.2's default): no window, no hook.
/// Every routing fact answers false (every verdict is a wall-lane
/// verdict) and every fetch is refused with [`BridgeError::RendererGone`]
/// — the "bridge not injected" degrade-to-wall signal, panic-free.
pub struct NoBridge;

#[async_trait]
impl PageBridge for NoBridge {
    fn route_facts(
        &self,
        _session: Option<&crate::platform::contract::AdapterSession>,
    ) -> XhsBridgeRouteFacts {
        // Every fact false: the structural degrade — wall lane by
        // construction, not a runtime coincidence.
        XhsBridgeRouteFacts::default()
    }

    async fn fetch(&self, _request: BridgeRequest) -> Result<BridgeAnswer, BridgeError> {
        Err(BridgeError::RendererGone)
    }
}

/// One bridged send's outcome, in the calling seam's language (§4.6's
/// mid-flight rows): what the router does after the port has answered.
#[derive(Debug)]
pub enum BridgedSend {
    /// A deliverable body (an answer whose body passed the object gate):
    /// handed to the caller's existing body classification unchanged —
    /// P17, the bridge only swaps the transport face.
    Delivered(Vec<u8>),
    /// The whole request must walk the wall lane instead: a degrading
    /// bridge error (X4/X5) or the exhausted ladder (X6) — the
    /// structural fallback, never a terminal.
    Degrade,
    /// A terminal, already-classified adapter answer (§4.7's
    /// `SignatureRejected` SignFailure, P12's BadResponse SignFailure,
    /// §4.4's `SignatureFnMissing` SignFailure) — surfaced as-is, never
    /// degraded, never retried on another channel here.
    Terminal(AdapterError),
}

/// Drives one bridge request through the port (P10-P12, adapted): the
/// ladder classifies each answer, the tier waits pace the transient
/// retries, and the delivered bodies face the same gates the wall lane's
/// classification applies. This is the client role the T 5.9
/// hidden-window client inherits.
pub async fn send_bridged(bridge: &dyn PageBridge, request: &BridgeRequest) -> BridgedSend {
    let mut ladder = RetryLadder::new();
    loop {
        let answer = match bridge.fetch(request.clone()).await {
            Ok(answer) => answer,
            Err(error) => {
                return match error.adapter_error() {
                    Some(terminal) => BridgedSend::Terminal(terminal),
                    None => BridgedSend::Degrade,
                };
            }
        };
        match ladder.observe_answer(&answer) {
            // §4.7: 406 with a page signature, or 403/429 — terminal.
            // The page signature is the strongest signing available, so
            // no retry; the SignFailure surfaces.
            RetryStep::Terminal => {
                let detail = if answer.status == 406 {
                    "the page-signed request was still rejected by the x-s/x-t signature wall (HTTP 406)"
                } else {
                    "the page-bridge answered a forbidden status (403/429): the page signature is the strongest signing available"
                };
                return BridgedSend::Terminal(AdapterError::SignFailure {
                    platform: PLATFORM,
                    detail: detail.to_owned(),
                });
            }
            // The shared transient tier: wait the tier's delay, then
            // fetch the same request again inside the bridge.
            RetryStep::RetryAfter(delay) => {
                tokio::time::sleep(delay).await;
                continue;
            }
            // X6: the ladder is exhausted — the whole request degrades
            // to the wall lane.
            RetryStep::Exhausted => return BridgedSend::Degrade,
            RetryStep::Deliver => {
                // P12: only a JSON object body is an answer — anything
                // else takes the BadResponse exit.
                let value = match normalize_body(&answer.body) {
                    Ok(value) => value,
                    Err(error) => {
                        return match error.adapter_error() {
                            Some(terminal) => BridgedSend::Terminal(terminal),
                            None => BridgedSend::Degrade,
                        };
                    }
                };
                // No login check on this bridge (design §4.5): a body
                // that looks like a login gate is SignFailure (X7),
                // never LoginExpired. The caller's existing wall-lane
                // translation handles the classification.
                let _ = value; // P17: the body is the answer — the
                               // caller's existing classification runs
                               // on the raw body bytes, unchanged.
                return BridgedSend::Delivered(answer.body.into_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::request::BridgeMethod;
    use super::*;
    use std::sync::Mutex;

    /// One scripted step: the port's next answer.
    type Step = Result<BridgeAnswer, BridgeError>;

    /// The scripted-answer mock port (design §5.2): canned routing facts,
    /// a canned answer script replayed in order, and every fetch
    /// recorded.
    struct ScriptedPort {
        facts: XhsBridgeRouteFacts,
        script: Mutex<Vec<Step>>,
        fetched: Mutex<Vec<BridgeRequest>>,
    }

    impl ScriptedPort {
        fn new(facts: XhsBridgeRouteFacts, script: Vec<Step>) -> Self {
            Self {
                facts,
                script: Mutex::new(script),
                fetched: Mutex::new(Vec::new()),
            }
        }

        fn fetched(&self) -> Vec<BridgeRequest> {
            self.fetched.lock().expect("fetch log").clone()
        }
    }

    #[async_trait]
    impl PageBridge for ScriptedPort {
        fn route_facts(
            &self,
            _session: Option<&crate::platform::contract::AdapterSession>,
        ) -> XhsBridgeRouteFacts {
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

    fn all_true_facts() -> XhsBridgeRouteFacts {
        XhsBridgeRouteFacts {
            bridge_available: true,
        }
    }

    fn feed_request() -> BridgeRequest {
        BridgeRequest {
            path: "/api/sns/web/v1/feed".to_owned(),
            method: BridgeMethod::Post,
            query: String::new(),
            body: Some(r#"{"source_note_id":"65711e54000000000b01d3c3"}"#.to_owned()),
        }
    }

    fn answered(status: u16, body: &str) -> Step {
        Ok(BridgeAnswer {
            status,
            body: body.to_owned(),
        })
    }

    /// NoBridge — every routing fact false, every fetch refused.
    #[tokio::test]
    async fn no_bridge_answers_no_facts_and_refuses_every_fetch() {
        let facts = NoBridge.route_facts(None);
        assert_eq!(facts, XhsBridgeRouteFacts::default());
        assert!(!facts.bridge_available);

        assert_eq!(
            NoBridge.fetch(feed_request()).await,
            Err(BridgeError::RendererGone),
            "an un-injected port refuses the fetch with the degrade signal"
        );
    }

    /// A 406 (page-signed rejection) is terminal — one fetch, zero
    /// retries, SignFailure surfaces (§4.7).
    #[tokio::test]
    async fn signature_rejection_is_terminal() {
        let port = ScriptedPort::new(all_true_facts(), vec![answered(406, "")]);
        match send_bridged(&port, &feed_request()).await {
            BridgedSend::Terminal(AdapterError::SignFailure { platform, detail }) => {
                assert_eq!(platform, PLATFORM);
                assert!(
                    detail.contains("406") || detail.contains("rejected"),
                    "the failure must name the rejection: {detail}"
                );
            }
            other => panic!("a 406 must surface a terminal SignFailure, got {other:?}"),
        }
        assert_eq!(port.fetched().len(), 1, "a 406 never retries");
    }

    /// 403/429 are terminal (mirror Argus).
    #[tokio::test]
    async fn forbidden_statuses_are_terminal() {
        for status in [403u16, 429] {
            let port = ScriptedPort::new(all_true_facts(), vec![answered(status, "")]);
            match send_bridged(&port, &feed_request()).await {
                BridgedSend::Terminal(AdapterError::SignFailure { platform, .. }) => {
                    assert_eq!(platform, PLATFORM, "status {status}");
                }
                other => panic!("status {status} must be terminal, got {other:?}"),
            }
            assert_eq!(port.fetched().len(), 1, "status {status} never retries");
        }
    }

    /// The shared transient tier — 5xx and empty-200 walk the ladder,
    /// a delivered body ends the walk (P17).
    #[tokio::test(start_paused = true)]
    async fn transient_tiers_retry_then_deliver() {
        let body = r#"{"code":0,"data":{"note":{"id":"abc"}}}"#;
        let port = ScriptedPort::new(
            all_true_facts(),
            vec![
                answered(500, ""),
                answered(200, ""),
                answered(503, "non-empty"),
                answered(200, body),
            ],
        );
        match send_bridged(&port, &feed_request()).await {
            BridgedSend::Delivered(bytes) => assert_eq!(bytes, body.as_bytes().to_vec()),
            other => panic!("the delivered answer must pass through, got {other:?}"),
        }
        assert_eq!(port.fetched().len(), 4);
    }

    /// The fourth transient exhausts the ladder (X6) — degrade.
    #[tokio::test(start_paused = true)]
    async fn the_fourth_transient_exhausts_to_degrade() {
        let port = ScriptedPort::new(
            all_true_facts(),
            vec![
                answered(500, ""),
                answered(200, ""),
                answered(503, ""),
                answered(500, ""),
            ],
        );
        match send_bridged(&port, &feed_request()).await {
            BridgedSend::Degrade => {}
            other => panic!("an exhausted ladder must degrade, got {other:?}"),
        }
        assert_eq!(port.fetched().len(), 4);
    }

    /// Every port error state's lane outcome.
    #[tokio::test]
    async fn every_port_error_state_classifies_through_the_lane() {
        for error in BridgeError::ALL {
            let port = ScriptedPort::new(all_true_facts(), vec![Err(error)]);
            let outcome = send_bridged(&port, &feed_request()).await;
            match error {
                BridgeError::BadResponse
                | BridgeError::SignatureFnMissing
                | BridgeError::SignatureRejected => assert!(
                    matches!(
                        outcome,
                        BridgedSend::Terminal(AdapterError::SignFailure { platform, .. })
                            if platform == PLATFORM
                    ),
                    "{error:?} must surface SignFailure, got {outcome:?}"
                ),
                BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge => assert!(
                    matches!(outcome, BridgedSend::Degrade),
                    "{error:?} must degrade, got {outcome:?}"
                ),
            }
        }
    }

    /// A non-object delivered body is a terminal SignFailure (P12).
    #[tokio::test]
    async fn non_object_delivered_bodies_are_terminal_sign_failures() {
        for body in [
            "<html>challenge</html>",
            "[]",
            "\"a string\"",
            "42",
            "not json",
        ] {
            let port = ScriptedPort::new(all_true_facts(), vec![answered(200, body)]);
            match send_bridged(&port, &feed_request()).await {
                BridgedSend::Terminal(AdapterError::SignFailure { platform, .. }) => {
                    assert_eq!(platform, PLATFORM, "body: {body}");
                }
                other => panic!("body {body:?} must surface SignFailure, got {other:?}"),
            }
        }
    }

    /// The lane feeds the request verbatim.
    #[tokio::test]
    async fn the_lane_feeds_the_request_verbatim() {
        let body = r#"{"code":0,"note_id_num":7350549646003625473}"#;
        let port = ScriptedPort::new(all_true_facts(), vec![answered(200, body)]);
        match send_bridged(&port, &feed_request()).await {
            BridgedSend::Delivered(bytes) => {
                assert_eq!(bytes, body.as_bytes().to_vec());
                let text = String::from_utf8(bytes).expect("utf-8 body");
                assert!(text.contains("7350549646003625473"));
            }
            other => panic!("the object body must deliver, got {other:?}"),
        }
        let fetched = port.fetched();
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0], feed_request());
    }
}
