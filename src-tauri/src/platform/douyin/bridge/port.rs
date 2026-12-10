//! The in-process page-bridge port (T U.18b, design §4.2/§4.3) — the
//! async seam that replaces the reference's shell↔sidecar loopback
//! channel (design §4.5: single process — nothing to authenticate,
//! nothing to listen on).
//!
//! # The port and the default
//!
//! [`PageBridge`] is the platform router's seam (the `CookieSource`
//! pattern of `account::login`): the platform layer defines and calls
//! it; the implementer lives app-side. Two methods, both data-in/data-out:
//!
//! - [`PageBridge::route_facts`] — the profile-side matrix arms the
//!   router cannot derive (§3's D1 login clause, D2 ownership, D5
//!   liveness). §4.3's ownership note: the app-side implementation
//!   holds the profile accounting **and** the run's account context, so
//!   the platform layer consumes the verdicts and never learns the
//!   account concept.
//! - [`PageBridge::fetch`] — one page-signed fetch (P5/P9): the request
//!   goes in (SDK params already stripped, P4/P8-validated), the page's
//!   answer — the HTTP status plus the raw body text — comes back (P7:
//!   precision lives in the text).
//!
//! [`NoBridge`] is the default (§4.2): no window, no hook — every fact
//! answers false (every routing verdict is a direct verdict), and every
//! fetch is refused with [`BridgeError::RendererGone`]: the
//! degrade-to-direct signal is structural, never a runtime coincidence.
//!
//! # The client-side lane
//!
//! [`send_bridged`] drives one request through the port — the role the
//! T U.19 hidden-window client inherits: the retry ladder (P11: Argus
//! 403/429 terminal vs the shared 1/2/5s ×3 transient tier), the body
//! gates (P12's object normalization, P10's login check through the
//! shared `meta::is_login_required` classifier — the same single source
//! the direct chain's 2483 rule reads), and the error classification
//! (P9's translation table). The lane adds no policy of its own: every
//! decision routes through the skeleton's tables. The only effects are
//! the port's `fetch` and the tier wait between retries
//! (`tokio::time::sleep` — the paused test clock drives the suites,
//! real time drives production).
//!
//! Zero WebView discipline: no tauri/wry types, no windows, no eval —
//! the T U.19 client implements the port against the hidden window;
//! the suites drive it with scripted-answer mocks (design §5.2).

use async_trait::async_trait;

use super::error::BridgeError;
use super::numbers::normalize_body;
use super::retry::{RetryLadder, RetryStep};
use super::{BridgeAnswer, BridgeRequest};
use crate::platform::contract::{AdapterError, AdapterSession};
use crate::platform::douyin::meta::is_login_required;
use crate::platform::douyin::PLATFORM;

/// The routing facts the port owns (§3's matrix arms the platform layer
/// cannot derive): the D2 ownership comparison, D1's profile login
/// marker, and D5's window liveness. The default is the
/// [`NoBridge`](struct@NoBridge) shape — every fact false, so every
/// gathered verdict is a direct verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BridgeRouteFacts {
    /// D2: whether the request's account is the hidden window's profile
    /// owner (the last landed login; unknown ownership counts as a
    /// mismatch — an unowned profile's cookies are nobody's to spend).
    pub account_is_profile_owner: bool,
    /// D1's login clause: whether the profile carries a login-marker
    /// cookie — without it the partition's page fetch would answer
    /// NOT_LOGGED_IN anyway, so the request takes the direct chain and
    /// its own classifiers decide.
    pub profile_logged_in: bool,
    /// D5: whether the bridge window is alive with its hook present (a
    /// window that failed to open, failed to load, or lacks the hook is
    /// never routed to).
    pub bridge_available: bool,
}

/// The in-process page-bridge port (design §4.2): the platform router's
/// seam. The router seam (`meta`'s `web_send_soft_refresh`, §4.3)
/// gathers the facts once per call, runs the pure
/// [`bridge_route`](super::bridge_route) matrix on them, and — only on
/// the `Bridge` verdict — hands the request to
/// [`fetch`](Self::fetch).
#[async_trait]
pub trait PageBridge: Send + Sync {
    /// The routing facts for one request's session context (§4.3's
    /// ownership note: the implementer holds the profile accounting and
    /// the run's account context; the platform layer consumes the
    /// verdicts, never the account concept). Called once per platform
    /// entry, before any routing decision.
    fn route_facts(&self, session: Option<&AdapterSession>) -> BridgeRouteFacts;

    /// One page-signed fetch through the hidden window's page (P5/P9):
    /// the request — SDK-managed params stripped by the sender (P6),
    /// the whitelist and the 64 KiB cap validated (P4/P8) — goes in;
    /// the page's answer — the HTTP status plus the raw body text
    /// (P7: precision lives in the text) — comes back.
    async fn fetch(&self, request: BridgeRequest) -> Result<BridgeAnswer, BridgeError>;
}

/// The un-injected bridge (§4.2's default): no window, no hook. Every
/// routing fact answers false (every verdict is a direct verdict) and
/// every fetch is refused with [`BridgeError::RendererGone`] — the
/// "bridge not injected" degrade-to-direct signal, panic-free. The
/// router's own pre-flight facts keep the fetch arm unreachable in
/// practice; it exists so a `fetch` that somehow reaches an un-injected
/// port still degrades instead of panicking or pretending.
pub struct NoBridge;

#[async_trait]
impl PageBridge for NoBridge {
    fn route_facts(&self, _session: Option<&AdapterSession>) -> BridgeRouteFacts {
        // Every fact false: the structural degrade — direct by
        // construction, not a runtime coincidence.
        BridgeRouteFacts::default()
    }

    async fn fetch(&self, _request: BridgeRequest) -> Result<BridgeAnswer, BridgeError> {
        Err(BridgeError::RendererGone)
    }
}

/// One bridged send's outcome, in the calling seam's language (§4.3's
/// mid-flight rows): what the router does after the port has answered.
#[derive(Debug)]
pub enum BridgedSend {
    /// A deliverable body (an answer whose body passed the object gate
    /// and the login check): handed to the caller's existing body
    /// classification unchanged — P17, the bridge only swaps the
    /// transport face.
    Delivered(Vec<u8>),
    /// The whole request must walk the direct chain instead: a degrading
    /// bridge error (D5/D6) or the exhausted ladder (D7) — the
    /// structural fallback, never a terminal.
    Degrade,
    /// A terminal, already-classified adapter answer (P10's LoginExpired
    /// through `is_login_required`, P11's Argus SignFailure, P12's
    /// BadResponse SignFailure) — surfaced as-is, never degraded, never
    /// retried on another channel here.
    Terminal(AdapterError),
}

/// Drives one bridge request through the port (P10-P12): the ladder
/// classifies each answer, the tier waits pace the transient retries,
/// and the delivered bodies face the same gates the direct chain's
/// classification applies. This is the client role the T U.19
/// hidden-window client inherits.
pub async fn send_bridged(bridge: &dyn PageBridge, request: &BridgeRequest) -> BridgedSend {
    let mut ladder = RetryLadder::new();
    loop {
        let answer = match bridge.fetch(request.clone()).await {
            Ok(answer) => answer,
            Err(error) => {
                // The port's own answer-states surface through the
                // shared translation (P9/P10/P12); the five
                // availability/refusal states degrade (D4/D5/D6, P8).
                return match error.adapter_error() {
                    Some(terminal) => BridgedSend::Terminal(terminal),
                    None => BridgedSend::Degrade,
                };
            }
        };
        match ladder.observe_answer(&answer) {
            // P11: an Argus rejection is terminal — the page signature
            // is the strongest signing available, so no retry, no
            // channel change; the SignFailure surfaces.
            RetryStep::ArgusTerminal => {
                return BridgedSend::Terminal(AdapterError::SignFailure {
                    platform: PLATFORM,
                    detail: "the page-bridge answered an Argus rejection (403/429): \
                             the page signature is the strongest signing available"
                        .to_owned(),
                });
            }
            // The shared transient tier: wait the tier's delay, then
            // fetch the same request again inside the bridge (P11).
            RetryStep::RetryAfter(delay) => {
                tokio::time::sleep(delay).await;
                continue;
            }
            // D7: the ladder is exhausted — the whole request degrades
            // to the direct chain, where the existing answer judgments
            // take over.
            RetryStep::Exhausted => return BridgedSend::Degrade,
            RetryStep::Deliver => {
                // P12: only a JSON object body is an answer — anything
                // else takes the BadResponse exit (the direct chain's
                // non-JSON family), through the shared translation.
                let value = match normalize_body(&answer.body) {
                    Ok(value) => value,
                    Err(error) => {
                        return match error.adapter_error() {
                            Some(terminal) => BridgedSend::Terminal(terminal),
                            None => BridgedSend::Degrade,
                        };
                    }
                };
                // P10: the login check reads the delivered body through
                // the shared classifier — the same single source the
                // direct chain's 2483 rule reads (ERR-04's LoginExpired
                // exit).
                if is_login_required(&value) {
                    return BridgedSend::Terminal(AdapterError::LoginExpired {
                        platform: PLATFORM,
                    });
                }
                // P17: the body is the answer — the caller's existing
                // classification runs on it, unchanged.
                return BridgedSend::Delivered(answer.body.into_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::BridgeMethod;
    use super::*;
    use std::sync::Mutex;

    /// One scripted step: the port's next answer (an answer or an
    /// error).
    type Step = Result<BridgeAnswer, BridgeError>;

    /// The scripted-answer mock port (design §5.2; the `CookieSource`
    /// suite's ScriptedSource pattern): canned routing facts, a canned
    /// answer script replayed in order (the last step repeats when the
    /// script runs dry; an empty script refuses like a gone window),
    /// and every fetch recorded.
    struct ScriptedPort {
        facts: BridgeRouteFacts,
        script: Mutex<Vec<Step>>,
        fetched: Mutex<Vec<BridgeRequest>>,
    }

    impl ScriptedPort {
        fn new(facts: BridgeRouteFacts, script: Vec<Step>) -> Self {
            Self {
                facts,
                script: Mutex::new(script),
                fetched: Mutex::new(Vec::new()),
            }
        }

        /// The fetch log, in arrival order.
        fn fetched(&self) -> Vec<BridgeRequest> {
            self.fetched.lock().expect("fetch log").clone()
        }
    }

    #[async_trait]
    impl PageBridge for ScriptedPort {
        fn route_facts(&self, _session: Option<&AdapterSession>) -> BridgeRouteFacts {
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

    /// The matrix's every-clause-true facts (D1's profile-side half).
    fn all_true_facts() -> BridgeRouteFacts {
        BridgeRouteFacts {
            account_is_profile_owner: true,
            profile_logged_in: true,
            bridge_available: true,
        }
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

    /// One scripted answer step.
    fn answered(status: u16, body: &str) -> Step {
        Ok(BridgeAnswer {
            status,
            body: body.to_owned(),
        })
    }

    /// U18B-A3: `NoBridge` — every routing fact false (every verdict
    /// direct, by structure), and every fetch refused with the
    /// RendererGone degrade signal (§4.2), panic-free.
    #[tokio::test]
    async fn no_bridge_answers_no_facts_and_refuses_every_fetch() {
        let facts = NoBridge.route_facts(None);
        assert_eq!(facts, BridgeRouteFacts::default());
        assert!(!facts.account_is_profile_owner);
        assert!(!facts.profile_logged_in);
        assert!(!facts.bridge_available);

        assert_eq!(
            NoBridge.fetch(detail_request()).await,
            Err(BridgeError::RendererGone),
            "an un-injected port refuses the fetch with the degrade signal"
        );
    }

    /// U18B-A4: an Argus rejection (403/429, body shape irrelevant) is
    /// terminal inside the bridge — one fetch, zero retries, and the
    /// SignFailure surfaces (P11: the page signature is the strongest
    /// signing; changing channels cannot improve the answer).
    #[tokio::test]
    async fn argus_rejections_are_terminal_sign_failures() {
        for status in [403u16, 429] {
            let port = ScriptedPort::new(all_true_facts(), vec![answered(status, "")]);
            match send_bridged(&port, &detail_request()).await {
                BridgedSend::Terminal(AdapterError::SignFailure { platform, .. }) => {
                    assert_eq!(platform, PLATFORM, "status {status}");
                }
                other => {
                    panic!("status {status} must surface a terminal SignFailure, got {other:?}")
                }
            }
            assert_eq!(port.fetched().len(), 1, "an Argus answer never retries");
        }
    }

    /// U18B-A4: the shared transient tier — 5xx and empty-200 answers
    /// walk the 1/2/5s ladder inside the bridge (P11 同档: one budget
    /// for both families), and a delivered body ends the walk, passed
    /// through verbatim (P17).
    #[tokio::test(start_paused = true)]
    async fn transient_tiers_retry_then_deliver() {
        let body = r#"{"status_code":0,"aweme_detail":{}}"#;
        let port = ScriptedPort::new(
            all_true_facts(),
            vec![
                answered(500, ""),          // the 5xx family
                answered(200, ""),          // the empty-200 marker
                answered(500, "non-empty"), // 5xx with a body — still 5xx
                answered(200, body),
            ],
        );
        match send_bridged(&port, &detail_request()).await {
            BridgedSend::Delivered(bytes) => assert_eq!(bytes, body.as_bytes().to_vec()),
            other => panic!("the delivered answer must pass through verbatim, got {other:?}"),
        }
        assert_eq!(
            port.fetched().len(),
            4,
            "three transients, then the deliver"
        );
    }

    /// U18B-A4: the fourth transient exhausts the ladder (D7) — the
    /// whole request degrades to the direct chain, and the lane's
    /// fetch count pins the 1/2/5/then-exhausted walk.
    #[tokio::test(start_paused = true)]
    async fn the_fourth_transient_exhausts_to_the_direct_degrade() {
        let port = ScriptedPort::new(
            all_true_facts(),
            vec![
                answered(500, ""),
                answered(200, ""),
                answered(503, ""),
                answered(500, ""),
            ],
        );
        match send_bridged(&port, &detail_request()).await {
            BridgedSend::Degrade => {}
            other => panic!("an exhausted ladder must degrade, got {other:?}"),
        }
        assert_eq!(port.fetched().len(), 4, "three tiers, then exhaustion");
    }

    /// U18B-A2/A4 (error table): every port error state's lane outcome
    /// — the two answer-states surface through the shared translation
    /// (P10's LoginExpired, P12's SignFailure), the five
    /// availability/refusal states degrade (D4/D5/D6, P8). The table
    /// mirrors the skeleton's own classification tables, driven through
    /// the lane.
    #[tokio::test]
    async fn every_port_error_state_classifies_through_the_lane() {
        for error in BridgeError::ALL {
            let port = ScriptedPort::new(all_true_facts(), vec![Err(error)]);
            let outcome = send_bridged(&port, &detail_request()).await;
            match error {
                BridgeError::NotLoggedIn => assert!(
                    matches!(
                        outcome,
                        BridgedSend::Terminal(AdapterError::LoginExpired { platform })
                            if platform == PLATFORM
                    ),
                    "NotLoggedIn must surface LoginExpired (P10), got {outcome:?}"
                ),
                BridgeError::BadResponse => assert!(
                    matches!(
                        outcome,
                        BridgedSend::Terminal(AdapterError::SignFailure { platform, .. })
                            if platform == PLATFORM
                    ),
                    "BadResponse must surface SignFailure (P12), got {outcome:?}"
                ),
                BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge => assert!(
                    matches!(outcome, BridgedSend::Degrade),
                    "{error:?} must degrade to the direct chain, got {outcome:?}"
                ),
            }
        }
    }

    /// U18B-A2/P10 (the response single source): a **delivered body**
    /// that hits the shared login rule surfaces LoginExpired — the same
    /// classifier (`is_login_required`) and the same exit the direct
    /// chain's 2483 rule reads; and the port's own NotLoggedIn answer
    /// takes the same exit.
    #[tokio::test]
    async fn login_required_answers_share_the_direct_chain_exit() {
        // The delivered-body form: a 2483 body through the port.
        let login_body = r#"{"status_code":2483,"status_msg":"请先登录","aweme_detail":null}"#;
        let port = ScriptedPort::new(all_true_facts(), vec![answered(200, login_body)]);
        match send_bridged(&port, &detail_request()).await {
            BridgedSend::Terminal(AdapterError::LoginExpired { platform }) => {
                assert_eq!(platform, PLATFORM);
            }
            other => panic!("a login-required body must surface LoginExpired, got {other:?}"),
        }
        assert_eq!(port.fetched().len(), 1, "no retry past a login answer");

        // The port-answer form: NotLoggedIn maps to the same exit.
        let port = ScriptedPort::new(all_true_facts(), vec![Err(BridgeError::NotLoggedIn)]);
        match send_bridged(&port, &detail_request()).await {
            BridgedSend::Terminal(AdapterError::LoginExpired { .. }) => {}
            other => panic!("NotLoggedIn must surface LoginExpired, got {other:?}"),
        }
    }

    /// U18B-A2/P12: a delivered body that is not a JSON object (a
    /// challenge page, HTML, a bare literal) takes the BadResponse
    /// exit — SignFailure, the direct chain's non-JSON family, never a
    /// silent `{}` and never a degrade.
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
            match send_bridged(&port, &detail_request()).await {
                BridgedSend::Terminal(AdapterError::SignFailure { platform, .. }) => {
                    assert_eq!(platform, PLATFORM, "body: {body}");
                }
                other => panic!("body {body:?} must surface SignFailure, got {other:?}"),
            }
        }
    }

    /// U18B-A2: the lane feeds the request to the port verbatim — the
    /// recorded fetch equals the request (path, method, params), and a
    /// delivered 19-digit id body passes through untouched (P7's
    /// precision lane).
    #[tokio::test]
    async fn the_lane_feeds_the_request_verbatim_and_passes_the_body_through() {
        let body = r#"{"status_code":0,"collects_id":7350549646003625473}"#;
        let port = ScriptedPort::new(all_true_facts(), vec![answered(200, body)]);
        match send_bridged(&port, &detail_request()).await {
            BridgedSend::Delivered(bytes) => {
                assert_eq!(bytes, body.as_bytes().to_vec());
                let text = String::from_utf8(bytes).expect("utf-8 body");
                assert!(text.contains("7350549646003625473"));
            }
            other => panic!("the object body must deliver, got {other:?}"),
        }
        let fetched = port.fetched();
        assert_eq!(fetched.len(), 1);
        assert_eq!(
            fetched[0],
            detail_request(),
            "the port sees the request verbatim"
        );
    }
}
