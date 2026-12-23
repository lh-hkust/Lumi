//! Integration suite for the mobile App chain (`mobile.rs`) — the
//! Story25 detail fallback, all offline against the shared loopback mock:
//!
//! * anonymous device registration (the `X-Gorgon` / `X-Khronos` /
//!   `X-SS-STUB` signed POST) then the `X-Gorgon`-signed detail GET;
//! * a 200 with an empty body is a *device* rejection — one retry on a
//!   fresh device, never more;
//! * every other failure (registration without ids, non-200 detail, a
//!   different aweme answered) keeps the device and answers `None`;
//! * the client-level story routing accounts the per-work failure.
//!
//! The process-level device cache is shared by every test in this binary
//! — [`CHAIN`] serializes the suite and each test resets the cache first.

mod common;

use common::*;
use douyin_api::client::item_reasons;
use douyin_api::mobile::{self, MobileAppParams};
use serde_json::json;
use tokio::sync::{Mutex, MutexGuard};

/// Serializes the suite around the process-level device cache.
static CHAIN: Mutex<()> = Mutex::const_new(());

/// The suite's lock: held for the whole test, with a clean device cache —
/// the reset must sit **inside** the lock, or a finishing test registers
/// a device after the waiter cleaned (and before it runs).
async fn chain() -> MutexGuard<'static, ()> {
    let guard = CHAIN.lock().await;
    mobile::reset_device_cache().await;
    guard
}

/// The mock chain's registration path.
const REGISTER_PATH: &str = "/app/register";
/// The mock chain's detail path.
const DETAIL_PATH: &str = "/app/detail";

/// The injectable App parameters pointed at the mock.
fn app_params(base: &str) -> MobileAppParams {
    MobileAppParams {
        register_url: format!("{base}{REGISTER_PATH}"),
        detail_url: format!("{base}{DETAIL_PATH}"),
        ..MobileAppParams::default()
    }
}

/// One registered device's mock answer.
fn registered() -> MockResponse {
    MockResponse::ok(json!({"device_id_str": "123456", "install_id_str": "654321"}))
}

/// One answered detail's mock body.
fn detail_body() -> serde_json::Value {
    json!({"aweme_detail": {"aweme_id": "711", "desc": "story"}})
}

#[tokio::test]
async fn story_detail_registers_device_then_fetches_detail() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new("POST", REGISTER_PATH, vec![registered()]),
        MockRoute::new("GET", DETAIL_PATH, vec![MockResponse::ok(detail_body())]),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    let detail = detail.expect("the chain answers");
    assert_eq!(detail["aweme_id"], "711");

    // The registration: an X-Gorgon/X-Khronos signed POST with the
    // X-SS-STUB body digest and the JSON content type.
    let register = server.first_request_for(REGISTER_PATH);
    assert_eq!(register.method, "POST");
    let headers = register.headers.to_ascii_lowercase();
    assert!(headers.contains("x-gorgon:"), "the Gorgon signature rides");
    assert!(headers.contains("x-khronos:"), "the timestamp rides");
    assert!(
        headers.contains("x-ss-stub:"),
        "the body digest rides (the md5 of the register body)"
    );
    assert!(headers.contains("content-type: application/json; charset=utf-8"));
    assert!(
        headers.contains("user-agent: com.ss.android.ugc.aweme/390500"),
        "the Cronet UA rides: {headers}"
    );
    assert!(register.body.starts_with("{\"magic_tag\":\"ss_app_log\""));
    assert!(register.body.contains("\"device_model\":\"Pixel 6\""));
    assert!(
        register.query_value("cdid").is_some(),
        "the device cookie ids ride"
    );
    assert!(
        register.query_value("openudid").is_some(),
        "the open udid rides"
    );
    assert_eq!(
        register.query_value("cpu_support64").as_deref(),
        Some("true")
    );

    // The detail: an X-Gorgon signed GET with the device ids.
    let detail_request = server.first_request_for(DETAIL_PATH);
    let headers = detail_request.headers.to_ascii_lowercase();
    assert!(headers.contains("x-gorgon:"), "the Gorgon signature rides");
    assert!(!headers.contains("x-ss-stub:"), "no body, no stub");
    assert_eq!(
        detail_request.query_value("aweme_id").as_deref(),
        Some("711")
    );
    assert_eq!(
        detail_request.query_value("device_id").as_deref(),
        Some("123456")
    );
    assert_eq!(detail_request.query_value("iid").as_deref(), Some("654321"));
    assert_eq!(
        detail_request.query_value("is_guest_mode").as_deref(),
        Some("0")
    );
    assert_eq!(
        detail_request.query_value("minor_status").as_deref(),
        Some("0")
    );
}

#[tokio::test]
async fn story_detail_swaps_the_device_on_an_empty_body_once() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new("POST", REGISTER_PATH, vec![registered()]),
        MockRoute::new(
            "GET",
            DETAIL_PATH,
            vec![MockResponse::Empty200, MockResponse::ok(detail_body())],
        ),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    assert_eq!(
        detail.expect("the fresh device answers")["aweme_id"],
        "711",
        "an empty 200 swaps the device and retries once"
    );
    assert_eq!(
        server.requests_for(REGISTER_PATH).len(),
        2,
        "a second anonymous device registered"
    );
    assert_eq!(server.requests_for(DETAIL_PATH).len(), 2);
}

#[tokio::test]
async fn story_detail_empty_body_never_recovering_answers_none() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new("POST", REGISTER_PATH, vec![registered()]),
        MockRoute::new("GET", DETAIL_PATH, vec![MockResponse::Empty200]),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    assert!(detail.is_none(), "every failure answers None");
    assert_eq!(
        server.requests_for(REGISTER_PATH).len(),
        2,
        "exactly two device attempts, never more"
    );
    assert_eq!(server.requests_for(DETAIL_PATH).len(), 2);
}

#[tokio::test]
async fn story_detail_registration_without_ids_answers_none() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new(
            "POST",
            REGISTER_PATH,
            vec![MockResponse::ok(
                json!({"device_id_str": "0", "install_id_str": "0"}),
            )],
        ),
        MockRoute::new("GET", DETAIL_PATH, vec![MockResponse::ok(detail_body())]),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    assert!(detail.is_none(), "all-zero ids are no device");
    assert_eq!(
        server.requests_for(DETAIL_PATH).len(),
        0,
        "no device, no detail"
    );
}

#[tokio::test]
async fn story_detail_http_error_keeps_the_device() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new("POST", REGISTER_PATH, vec![registered()]),
        MockRoute::new(
            "GET",
            DETAIL_PATH,
            vec![MockResponse::Status(500, "boom".to_owned())],
        ),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    assert!(detail.is_none(), "a non-200 is no device rejection");
    assert_eq!(
        server.requests_for(REGISTER_PATH).len(),
        1,
        "the device is kept — no re-registration"
    );
    assert_eq!(server.requests_for(DETAIL_PATH).len(), 1);
}

#[tokio::test]
async fn story_detail_different_aweme_answers_none() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new("POST", REGISTER_PATH, vec![registered()]),
        MockRoute::new(
            "GET",
            DETAIL_PATH,
            vec![MockResponse::ok(
                json!({"aweme_detail": {"aweme_id": "999"}}),
            )],
        ),
    ])
    .await;
    let detail = mobile::fetch_story_detail("711", None, &app_params(server.base())).await;
    assert!(detail.is_none(), "a different aweme is not the answer");
}

/// The client-level routing: the web endpoint's `story_25_filter` hands
/// over to the App chain; the chain failing (registration without ids)
/// accounts the per-work failure and the user-facing reason.
#[tokio::test]
async fn client_story_routing_accounts_the_failure() {
    let _guard = chain().await;
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/aweme/detail/",
            vec![MockResponse::ok(
                json!({"filter_detail": {"filter_reason": "story_25_filter"}}),
            )],
        ),
        MockRoute::new(
            "POST",
            REGISTER_PATH,
            vec![MockResponse::ok(
                json!({"device_id_str": "0", "install_id_str": "0"}),
            )],
        ),
        MockRoute::new("GET", DETAIL_PATH, vec![MockResponse::ok(detail_body())]),
    ])
    .await;
    let client =
        test_client_mobile(server.base(), REGISTER_PATH, DETAIL_PATH).expect("client builds");
    let detail = client
        .get_video_detail("711", false)
        .await
        .expect("the fallback never raises");
    assert!(detail.is_none());
    assert!(
        client.story_detail_failed("711").await,
        "the miss is recorded"
    );
    assert_eq!(
        client.detail_failure_reason("711").await,
        item_reasons::FAIL_STORY_DETAIL_UNAVAILABLE
    );
}
