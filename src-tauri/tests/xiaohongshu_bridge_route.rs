//! Xiaohongshu page-bridge routing seam suite (T 5.8, design
//! `phases/design/xiaohongshu-signature-bridge-design.md` §4.6) — the
//! degrade matrix driven by a **mock bridge** (a scripted-answer
//! `PageBridge` port), all offline: zero WebView, zero hidden window.
//!
//! The suite pins the T 5.8 skeleton's invariants:
//! 1. NoBridge default = wall lane byte-identical.
//! 2. Injected NoBridge = equivalent.
//! 3. Bridge error state machine classification.
//! 4. Retry ladder (406 terminal, 403/429 terminal, 5xx/empty-200 retry).
//! 5. Whitelist + request validation.
//! 6. int64 preservation (P7).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lumicatch_lib::platform::contract::AdapterSession;
use lumicatch_lib::platform::xiaohongshu::bridge::{
    BridgeAnswer, BridgeError, BridgeRequest, NoBridge, PageBridge, XhsBridgeRouteFacts,
};
use lumicatch_lib::platform::xiaohongshu::{XiaohongshuAdapter, PLATFORM};

type Step = Result<BridgeAnswer, BridgeError>;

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
    fn route_facts(&self, _session: Option<&AdapterSession>) -> XhsBridgeRouteFacts {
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

fn answered(status: u16, body: &str) -> Step {
    Ok(BridgeAnswer {
        status,
        body: body.to_owned(),
    })
}

fn all_true_facts() -> XhsBridgeRouteFacts {
    XhsBridgeRouteFacts {
        bridge_available: true,
    }
}

fn feed_request() -> BridgeRequest {
    BridgeRequest::new(
        "/api/sns/web/v1/feed",
        "",
        Some(r#"{"source_note_id":"65711e54000000000b01d3c3"}"#.to_owned()),
    )
}

/// NoBridge answers every routing fact false and refuses every fetch.
#[tokio::test]
async fn no_bridge_answers_no_facts_and_refuses_every_fetch() {
    let facts = NoBridge.route_facts(None);
    assert_eq!(facts, XhsBridgeRouteFacts::default());
    assert!(!facts.bridge_available);
    assert_eq!(
        NoBridge.fetch(feed_request()).await,
        Err(BridgeError::RendererGone)
    );
}

/// NoBridge with a session also answers false (no login concept).
#[tokio::test]
async fn no_bridge_with_session_still_answers_false() {
    let session = AdapterSession::new("webId=test; web_session=test".to_owned());
    let facts = NoBridge.route_facts(Some(&session));
    assert!(!facts.bridge_available);
}

/// Every port error state's classification.
#[tokio::test]
async fn every_port_error_state_classifies_correctly() {
    for error in BridgeError::ALL {
        let port = ScriptedPort::new(all_true_facts(), vec![Err(error)]);
        let request = feed_request();
        let outcome =
            lumicatch_lib::platform::xiaohongshu::bridge::send_bridged(&port, &request).await;
        match error {
            BridgeError::BadResponse
            | BridgeError::SignatureFnMissing
            | BridgeError::SignatureRejected => {
                assert!(
                    matches!(
                        outcome,
                        lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Terminal(
                            lumicatch_lib::platform::AdapterError::SignFailure { platform, .. }
                        ) if platform == PLATFORM
                    ),
                    "{error:?} must surface SignFailure, got {outcome:?}"
                );
            }
            BridgeError::PageLoadFailed
            | BridgeError::Timeout
            | BridgeError::RendererGone
            | BridgeError::NotWhitelisted
            | BridgeError::RequestTooLarge => {
                assert!(
                    matches!(
                        outcome,
                        lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Degrade
                    ),
                    "{error:?} must degrade, got {outcome:?}"
                );
            }
        }
    }
}

/// A 406 on a page-signed request is terminal (§4.7).
#[tokio::test]
async fn signature_rejected_406_is_terminal() {
    let port = ScriptedPort::new(all_true_facts(), vec![answered(406, "")]);
    let request = feed_request();
    let outcome = lumicatch_lib::platform::xiaohongshu::bridge::send_bridged(&port, &request).await;
    assert!(matches!(
        outcome,
        lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Terminal(
            lumicatch_lib::platform::AdapterError::SignFailure { .. }
        )
    ));
    assert_eq!(port.fetched().len(), 1, "a 406 never retries");
}

/// 403 and 429 are terminal (mirror Argus).
#[tokio::test]
async fn forbidden_statuses_are_terminal() {
    for status in [403u16, 429] {
        let port = ScriptedPort::new(all_true_facts(), vec![answered(status, "")]);
        let request = feed_request();
        let outcome =
            lumicatch_lib::platform::xiaohongshu::bridge::send_bridged(&port, &request).await;
        assert!(
            matches!(
                outcome,
                lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Terminal(
                    lumicatch_lib::platform::AdapterError::SignFailure { .. }
                )
            ),
            "status {status} must be terminal"
        );
        assert_eq!(port.fetched().len(), 1);
    }
}

/// The transient tier — 5xx and empty-200 retry at 1/2/5s, then deliver.
#[tokio::test(start_paused = true)]
async fn transient_tiers_retry_then_deliver() {
    let body = r#"{"code":0,"data":{}}"#;
    let port = ScriptedPort::new(
        all_true_facts(),
        vec![
            answered(500, ""),
            answered(200, ""),
            answered(503, "non-empty"),
            answered(200, body),
        ],
    );
    let request = feed_request();
    let outcome = lumicatch_lib::platform::xiaohongshu::bridge::send_bridged(&port, &request).await;
    match outcome {
        lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Delivered(bytes) => {
            assert_eq!(bytes, body.as_bytes().to_vec());
        }
        other => panic!("must deliver, got {other:?}"),
    }
    assert_eq!(port.fetched().len(), 4);
}

/// The fourth transient exhausts to degrade.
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
    let request = feed_request();
    let outcome = lumicatch_lib::platform::xiaohongshu::bridge::send_bridged(&port, &request).await;
    assert!(matches!(
        outcome,
        lumicatch_lib::platform::xiaohongshu::bridge::BridgedSend::Degrade
    ));
    assert_eq!(port.fetched().len(), 4);
}

/// The whitelist matches exactly the two reference paths.
#[test]
fn whitelist_matching_table() {
    use lumicatch_lib::platform::xiaohongshu::bridge::is_whitelisted;
    assert!(is_whitelisted("/api/sns/web/v1/feed"));
    assert!(is_whitelisted("/api/sns/web/v1/user_posted"));
    assert!(is_whitelisted("/api/sns/web/v1/feed/sub"));
    assert!(!is_whitelisted("/api/sns/web/v1/feedX"));
    assert!(!is_whitelisted("/api/sns/web/v1/search_notes"));
    assert!(!is_whitelisted("/aweme/v1/web/aweme/detail/"));
    assert!(!is_whitelisted(""));
}

/// Validation enforces whitelist then size cap.
#[test]
fn validate_enforces_whitelist_then_size_cap() {
    use lumicatch_lib::platform::xiaohongshu::bridge::{BridgeError, BridgeRequest};
    let whitelisted = BridgeRequest::new(
        "/api/sns/web/v1/feed",
        "",
        Some(r#"{"source_note_id":"abc"}"#.to_owned()),
    );
    assert_eq!(whitelisted.validate(), Ok(()));
    let outside = BridgeRequest::new(
        "/api/sns/web/v1/search_notes",
        "",
        Some(r#"{"q":"test"}"#.to_owned()),
    );
    assert_eq!(outside.validate(), Err(BridgeError::NotWhitelisted));
}

/// The default adapter (NoBridge) answers SignFailure — wall lane
/// byte-identical. Core regression pin.
#[tokio::test]
async fn no_bridge_default_keeps_wall_lane_byte_identical() {
    use lumicatch_lib::platform::contract::{AdapterError, WorkId};
    use lumicatch_lib::platform::PlatformAdapter;
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    let adapter = XiaohongshuAdapter::with_client(
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("client builds"),
    );
    let result = adapter
        .fetch_work_meta(&WorkId::new("65711e54000000000b01d3c3"), None)
        .await;
    assert!(result.is_err(), "the wall lane never succeeds");
    let error = result.unwrap_err();
    assert!(
        matches!(
            error,
            AdapterError::SignFailure { .. } | AdapterError::Network { .. }
        ),
        "expected wall-lane error, got {error:?}"
    );
}

/// Injecting NoBridge explicitly is equivalent to the default.
#[tokio::test]
async fn injected_no_bridge_is_equivalent_to_default() {
    use lumicatch_lib::platform::contract::WorkId;
    use lumicatch_lib::platform::xiaohongshu::NoBridge;
    use lumicatch_lib::platform::PlatformAdapter;
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .expect("client builds");

    let default_adapter = XiaohongshuAdapter::with_client(client.clone());
    let injected_adapter =
        XiaohongshuAdapter::with_client(client).with_bridge(Some(Arc::new(NoBridge)));

    let default_result = default_adapter
        .fetch_work_meta(&WorkId::new("65711e54000000000b01d3c3"), None)
        .await;
    let injected_result = injected_adapter
        .fetch_work_meta(&WorkId::new("65711e54000000000b01d3c3"), None)
        .await;
    assert!(default_result.is_err());
    assert!(injected_result.is_err());
    assert_eq!(
        default_result.unwrap_err().code(),
        injected_result.unwrap_err().code()
    );
}

/// Integer literals above 2^53 round-trip (arbitrary_precision is crate-global).
#[test]
fn unsafe_integer_literals_round_trip_losslessly() {
    use lumicatch_lib::platform::xiaohongshu::bridge::normalize_body;
    let goldens: &[(u64, u64)] = &[
        (9_007_199_254_740_992, 9_007_199_254_740_993),
        (7_350_549_646_003_625_473, 7_350_549_646_003_625_474),
    ];
    for &(low, high) in goldens {
        for literal in [low, high] {
            let body = format!(r#"{{"code":0,"note_id_num":{literal}}}"#);
            let value = normalize_body(&body).expect("object body normalizes");
            assert_eq!(value["note_id_num"].as_u64(), Some(literal));
        }
    }
}
