//! Integration suite for the client's three request channels — the
//! direct channel's retry/terminal/login semantics, the gated channel's
//! uifid/websign injection and bridge dispatch, and the page-bridge
//! channel's no-retry/degrade/not-logged-in semantics — all offline
//! against the shared loopback mock and the scripted bridge mock.
//!
//! These pin the behaviors every endpoint folds onto (the reference's
//! `_request_json` / `_request_json_gated` / `_request_json_via_page`).

mod common;

use common::*;
use douyin_api::client::page_request_failed;
use douyin_api::client::{BridgeError, BridgeResult};
use douyin_api::error::ApiClientError;
use serde_json::json;

/// The comment-list path — a plain direct-channel endpoint.
const COMMENT_PATH: &str = "/aweme/v1/web/comment/list/";

/// The mix/aweme path — a gated endpoint.
const MIX_AWEME_PATH: &str = "/aweme/v1/web/mix/aweme/";

// ---------------------------------------------------------------------------
// The direct channel
// ---------------------------------------------------------------------------

/// The reference's retry schedule: three attempts on risk-control statuses
/// (429 and the plain 403) and on transport failures, folding to the empty
/// payload when exhausted.
#[tokio::test]
async fn direct_channel_retries_risk_control_and_exhausts() {
    for status in [429u16, 403] {
        let server = spawn_mock(vec![MockRoute::new(
            "GET",
            COMMENT_PATH,
            vec![MockResponse::Status(status, "rate limited".to_owned())],
        )])
        .await;
        let client = test_client(server.base(), false).expect("client builds");
        let page = client
            .get_aweme_comments("711", 0, 20, false)
            .await
            .expect("exhaustion folds, it never raises");
        assert!(page.items.is_empty(), "status {status}");
        assert!(page_request_failed(&page), "status {status}");
        assert_eq!(
            server.requests_for(COMMENT_PATH).len(),
            3,
            "the 1/2/5 schedule buys three attempts (delay shrunk in tests)"
        );
    }
}

/// The exhausted risk-control answer surfaces its HTTP status through the
/// per-client observer — the anti-corruption hint for callers whose
/// error layer distinguishes rate limiting (429) from signature failures
/// (the payload itself stays empty per the failed⇒`{}` contract). The
/// happy path answers none, and a terminal Argus 403 never reaches the
/// observer either: its status rides the [`FailedPayload`]
/// classification (the deterministic-rejection family) instead — both
/// non-exhaustion arms are pinned here.
#[tokio::test]
async fn risk_control_exhaustion_surfaces_through_the_observer() {
    // The exhausted 429: three attempts, then the observer answers 429.
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![MockResponse::Status(429, "rate limited".to_owned())],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("exhaustion folds, it never raises");
    assert!(page_request_failed(&page));
    assert_eq!(client.last_risk_control_status(), Some(429));

    // The happy path: no exhaustion, no status.
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![MockResponse::ok(serde_json::json!({
            "status_code": 0,
            "comments": [],
        }))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("the happy page answers");
    assert!(!page_request_failed(&page));
    assert_eq!(client.last_risk_control_status(), None);

    // The terminal Argus 403: the deterministic rejection — one
    // attempt, the FailedPayload/REJECTED classification on the page,
    // and the observer stays quiet (the risk-control retry schedule
    // never ran).
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![MockResponse::argus(false)],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("the Argus rejection folds, it never raises");
    assert!(page.failure.is_some(), "the rejection is classified");
    assert!(
        !page
            .failure
            .as_ref()
            .expect("checked some")
            .websign_rejected
    );
    assert!(
        page_request_failed(&page),
        "the classified rejection is still a failed page"
    );
    assert_eq!(client.last_risk_control_status(), None);
    assert_eq!(
        server.requests_for(COMMENT_PATH).len(),
        1,
        "an Argus rejection is terminal — the schedule never ran"
    );
}

/// An empty 200 is the anti-bot signal: retried with a fresh signature,
/// then succeeding on the third attempt.
#[tokio::test]
async fn direct_channel_retries_empty_200_then_succeeds() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![
            MockResponse::Empty200,
            MockResponse::Empty200,
            MockResponse::ok(json!({"comments": [{"cid": "c1"}]})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert_eq!(server.requests_for(COMMENT_PATH).len(), 3);
}

/// Terminal statuses do not retry (404); server errors do (5xx).
#[tokio::test]
async fn direct_channel_terminal_vs_server_error_retries() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![MockResponse::Status(404, "gone".to_owned())],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert_eq!(
        server.requests_for(COMMENT_PATH).len(),
        1,
        "404 is terminal"
    );

    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![
            MockResponse::Status(500, "boom".to_owned()),
            MockResponse::ok(json!({"comments": [{"cid": "c1"}]})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1, "the 5xx retried and succeeded");
    assert_eq!(server.requests_for(COMMENT_PATH).len(), 2);
}

/// A non-JSON 200 (a challenge page) degrades to the empty payload without
/// burning retries.
#[tokio::test]
async fn direct_channel_non_json_200_degrades_without_retry() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        COMMENT_PATH,
        vec![MockResponse::Html("<html>challenge</html>".to_owned())],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, false)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert_eq!(server.requests_for(COMMENT_PATH).len(), 1);
}

/// The login-required contract: `status_code == 2483` or a login-asking
/// `status_msg` raises `LoginRequiredError`; the bare code 8 does not.
#[tokio::test]
async fn direct_channel_login_required_raises() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/profile/self/",
        vec![
            MockResponse::ok(json!({"status_code": 2483})),
            MockResponse::ok(json!({"status_code": 8, "status_msg": "用户未登录"})),
            MockResponse::ok(json!({"status_code": 8})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    match client.get_self_info().await {
        Err(ApiClientError::LoginRequired(error)) => assert_eq!(error.status_code, 2483),
        other => panic!("code 2483 raises, got {other:?}"),
    }
    match client.get_self_info().await {
        Err(ApiClientError::LoginRequired(error)) => {
            assert_eq!(error.status_code, 8);
            assert_eq!(error.status_msg, "用户未登录");
        }
        other => panic!("the login message raises, got {other:?}"),
    }
    match client.get_self_info().await {
        Ok(None) => (),
        other => panic!("the bare code 8 is a generic error, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The gated channel (direct side)
// ---------------------------------------------------------------------------

/// With a uifid cookie the gated direct channel injects the `uifid` query
/// parameter, the `uifid` request header and the pure-Rust websign
/// (`x-secsdk-web-signature`, appended last).
#[tokio::test]
async fn gated_direct_injects_uifid_param_header_and_websign() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/mix/detail/",
        vec![MockResponse::ok(json!({"mix_info": {"mix_id": "m1"}}))],
    )])
    .await;
    let client = test_client(server.base(), true).expect("client builds");
    let mix = client
        .get_mix_detail("m1")
        .await
        .expect("request folds")
        .expect("answered");
    assert_eq!(mix["mix_id"], "m1");
    let request = server.first_request_for("/aweme/v1/web/mix/detail/");
    assert_eq!(
        request.query_value("uifid").as_deref(),
        Some("synthetic-uifid"),
        "the uifid rides the params"
    );
    assert!(
        request.target.contains("x-secsdk-web-signature="),
        "the websign rides the URL: {}",
        request.target
    );
    let headers = request.headers.to_ascii_lowercase();
    assert!(
        headers.contains("uifid: synthetic-uifid"),
        "the uifid rides the headers too"
    );
}

/// Without a uifid cookie the request shape is unchanged (the empty
/// `uifid` param from the default query) and a deterministic rejection
/// classifies as `uifid_missing` — re-login recovers.
#[tokio::test]
async fn gated_without_uifid_keeps_shape_and_classifies() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        MIX_AWEME_PATH,
        vec![MockResponse::argus(true)],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_mix_aweme("m1", 0, 20)
        .await
        .expect("deterministic rejection is not an exception");
    let failure = page.failure.expect("the rejection classifies");
    assert_eq!(failure.status, 403);
    assert!(failure.uifid_missing, "no uifid cookie: re-login recovers");
    assert!(!failure.websign_rejected);
    assert!(!failure.via_bridge);
    assert_eq!(
        server.requests_for(MIX_AWEME_PATH).len(),
        1,
        "a deterministic rejection never retries"
    );
}

/// A websign carried and still rejected (no missing-uifid marker) is the
/// deterministic "signature no longer accepted" verdict — and the gated
/// endpoints record it on the client (the reference's default).
#[tokio::test]
async fn gated_websign_rejection_records_the_client_flag() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        MIX_AWEME_PATH,
        vec![MockResponse::argus(false)],
    )])
    .await;
    let client = test_client(server.base(), true).expect("client builds");
    let page = client
        .get_mix_aweme("m1", 0, 20)
        .await
        .expect("deterministic rejection is not an exception");
    let failure = page.failure.expect("the rejection classifies");
    assert!(failure.websign_rejected, "signed, still rejected");
    assert!(!failure.uifid_missing);
    assert!(
        client.websign_rejected(),
        "the client-level flag records the verdict (the reference's default)"
    );
}

// ---------------------------------------------------------------------------
// The gated channel (bridge side)
// ---------------------------------------------------------------------------

/// With a page bridge the gated endpoints dispatch to the bridge — the
/// mock server never sees a request — carrying the method and the POST
/// form data.
#[tokio::test]
async fn gated_endpoints_dispatch_to_the_bridge() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: Some(json!({"status_code": 0, "mix_info": {"mix_id": "m1"}})),
        text: String::new(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let mix = client
        .get_mix_detail("m1")
        .await
        .expect("request folds")
        .expect("answered");
    assert_eq!(mix["mix_id"], "m1");
    assert_eq!(server.total_requests(), 0, "the bridge bypasses the wire");
    let fetches = bridge.fetches();
    assert_eq!(fetches[0].1, "/aweme/v1/web/mix/detail/");
    assert_eq!(fetches[0].0, "GET");

    // The POST form data travels the bridge as the JSON body.
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: Some(json!({"status_code": 0, "aweme_list": [{"aweme_id": "a1"}]})),
        text: String::new(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let page = client
        .get_user_collection("", 7, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let fetches = bridge.fetches();
    assert_eq!(fetches[0].0, "POST", "the method travels the bridge");
    let data = fetches[0]
        .3
        .as_deref()
        .expect("the form data rides as JSON");
    assert!(data.contains("\"count\":\"20\""), "got {data}");
    assert!(data.contains("\"cursor\":\"7\""), "got {data}");
}

/// The page channel never retries a 403/429 (deterministic rejections);
/// a plain 403 folds to the empty payload and an Argus-marker 403 keeps
/// the `via_bridge` classification.
#[tokio::test]
async fn page_channel_does_not_retry_deterministic_failures() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 403,
        body: None,
        text: "rate limited".to_owned(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let mix = client.get_mix_detail("m1").await.expect("request folds");
    assert!(mix.is_none(), "a plain 403 folds to empty");
    assert_eq!(bridge.fetches().len(), 1, "no retries on the page channel");

    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 403,
        body: None,
        text: "Blocked by ArgusSecurityPlugin Signature Not Found".to_owned(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let page = client
        .get_mix_aweme("m1", 0, 20)
        .await
        .expect("request folds");
    let failure = page.failure.expect("the Argus marker classifies");
    assert_eq!(failure.status, 403);
    assert!(failure.via_bridge, "the classification carries the channel");
    assert_eq!(bridge.fetches().len(), 1, "still no retries");
}

/// The page channel retries only the transient failures — 5xx and the
/// empty-200 anti-bot shape.
#[tokio::test]
async fn page_channel_retries_transient_failures() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![
        Ok(BridgeResult {
            http_status: 500,
            body: None,
            text: "boom".to_owned(),
        }),
        Ok(BridgeResult {
            http_status: 200,
            body: Some(json!({"status_code": 0, "mix_info": {"mix_id": "m1"}})),
            text: String::new(),
        }),
    ]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let mix = client
        .get_mix_detail("m1")
        .await
        .expect("request folds")
        .expect("the retry answered");
    assert_eq!(mix["mix_id"], "m1");
    assert_eq!(bridge.fetches().len(), 2);

    let bridge = MockBridge::new(vec![
        Ok(BridgeResult {
            http_status: 200,
            body: None,
            text: String::new(),
        }),
        Ok(BridgeResult {
            http_status: 200,
            body: Some(json!({"status_code": 0, "mix_info": {"mix_id": "m1"}})),
            text: String::new(),
        }),
    ]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let mix = client
        .get_mix_detail("m1")
        .await
        .expect("request folds")
        .expect("the empty-200 retried and answered");
    assert_eq!(mix["mix_id"], "m1");
    assert_eq!(bridge.fetches().len(), 2);
}

/// A non-dict 200 body over the bridge (a challenge page) degrades to the
/// empty payload, exactly like the non-JSON direct 200.
#[tokio::test]
async fn page_channel_non_dict_body_degrades() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: Some(json!("challenge page")),
        text: "challenge page".to_owned(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let mix = client.get_mix_detail("m1").await.expect("request folds");
    assert!(mix.is_none(), "a non-dict body degrades to empty");
    assert_eq!(bridge.fetches().len(), 1, "no retries on a challenge page");
}

/// The bridge's not-logged-in signal translates to `LoginRequiredError`;
/// any other bridge failure propagates as the bridge error.
#[tokio::test]
async fn page_channel_login_and_transport_errors() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Err(BridgeError {
        code: BridgeError::NOT_LOGGED_IN.to_owned(),
        message: "the login window has no session".to_owned(),
    })]);
    let client = client_with_bridge(server.base(), bridge).expect("client builds");
    match client.get_mix_detail("m1").await {
        Err(ApiClientError::LoginRequired(_)) => (),
        other => panic!("not-logged-in translates, got {other:?}"),
    }

    let bridge = MockBridge::new(vec![Err(BridgeError {
        code: "TIMEOUT".to_owned(),
        message: "the page never answered".to_owned(),
    })]);
    let client = client_with_bridge(server.base(), bridge).expect("client builds");
    match client.get_mix_detail("m1").await {
        Err(ApiClientError::Bridge { code }) => assert_eq!(code, "TIMEOUT"),
        other => panic!("the bridge error propagates, got {other:?}"),
    }
}

/// A login-required payload over the bridge raises the same
/// `LoginRequiredError` the direct channel raises.
#[tokio::test]
async fn page_channel_login_required_from_the_payload() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: Some(json!({"status_code": 2483})),
        text: String::new(),
    })]);
    let client = client_with_bridge(server.base(), bridge).expect("client builds");
    match client.get_mix_detail("m1").await {
        Err(ApiClientError::LoginRequired(error)) => assert_eq!(error.status_code, 2483),
        other => panic!("the payload's login signal raises, got {other:?}"),
    }
}

/// The profile page's empty 200 over the bridge skips retries — the page
/// data is still available from the works list (the reference's
/// profile-specific carve-out).
#[tokio::test]
async fn page_channel_profile_empty_200_skips_retries() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: None,
        text: String::new(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let user = client
        .get_user_info_via_page(SEC_UID)
        .await
        .expect("request folds");
    assert!(user.is_none());
    assert_eq!(
        bridge.fetches().len(),
        1,
        "the profile's empty 200 skips retries"
    );
}

/// The synthetic creator id the channel tests share.
const SEC_UID: &str = "MS4wLjABAAAAtestsecuid";
