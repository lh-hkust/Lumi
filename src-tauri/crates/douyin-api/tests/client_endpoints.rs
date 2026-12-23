//! Integration suite for `DouyinApiClient`'s endpoint methods — every
//! endpoint the Lead's T3 matrix names, each with a **positive** case (the
//! recorded request shape — method, path, params, POST body, special
//! headers — plus the normalized response) and a **hostile** case (the
//! failure shape the endpoint must fold into its contract: empty after
//! retries, deterministic Argus rejection, login required, guard
//! short-circuit, or missing response keys).
//!
//! All offline: every request lands on the shared loopback mock
//! ([`common`]); every jar carries a synthetic msToken so the client never
//! reaches the real mssdk; retry delays are zero.

mod common;

use common::*;
use douyin_api::client::item_reasons;
use douyin_api::client::{page_request_failed, BridgeResult};
use douyin_api::error::ApiClientError;
use douyin_api::mobile;
use serde_json::json;

/// The synthetic creator id the endpoint tests share.
const SEC_UID: &str = "MS4wLjABAAAAtestsecuid";

/// The detail endpoint's path.
const DETAIL_PATH: &str = "/aweme/v1/web/aweme/detail/";

// ---------------------------------------------------------------------------
// get_video_detail
// ---------------------------------------------------------------------------

/// Positive: the first aid candidate answers the detail; the request
/// carries `aid=6383` (the reference's first candidate) and the
/// `aweme_id` parameter.
#[tokio::test]
async fn get_video_detail_first_aid_answers() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        DETAIL_PATH,
        vec![MockResponse::ok(
            json!({"aweme_detail": {"aweme_id": "711", "desc": "x"}}),
        )],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let detail = client
        .get_video_detail("711", false)
        .await
        .expect("request folds");
    assert_eq!(detail.expect("detail answered")["aweme_id"], "711");
    let request = server.first_request_for(DETAIL_PATH);
    assert_eq!(request.query_value("aid").as_deref(), Some("6383"));
    assert_eq!(request.query_value("aweme_id").as_deref(), Some("711"));
}

/// A non-story filter reason retries with the second aid candidate
/// (`1128`) — the reference's dual-aid loop.
#[tokio::test]
async fn get_video_detail_filter_reason_retries_next_aid() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        DETAIL_PATH,
        vec![
            MockResponse::ok(json!({"filter_detail": {"filter_reason": "images_base"}})),
            MockResponse::ok(json!({"aweme_detail": {"aweme_id": "711"}})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let detail = client
        .get_video_detail("711", false)
        .await
        .expect("request folds");
    assert_eq!(detail.expect("second aid answers")["aweme_id"], "711");
    let requests = server.requests_for(DETAIL_PATH);
    assert_eq!(requests.len(), 2, "both aid candidates queried");
    assert_eq!(requests[0].query_value("aid").as_deref(), Some("6383"));
    assert_eq!(requests[1].query_value("aid").as_deref(), Some("1128"));
}

/// Positive: `story_25_filter` routes straight to the App interface — the
/// web loop stops, a device registers, and the App detail answers.
#[tokio::test]
async fn get_video_detail_story_routes_to_the_app_interface() {
    mobile::reset_device_cache().await;
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            DETAIL_PATH,
            vec![MockResponse::ok(
                json!({"filter_detail": {"filter_reason": "story_25_filter"}}),
            )],
        ),
        MockRoute::new(
            "POST",
            "/app/register",
            vec![MockResponse::ok(json!({
                "device_id_str": "123456", "install_id_str": "654321"
            }))],
        ),
        MockRoute::new(
            "GET",
            "/app/detail",
            vec![MockResponse::ok(
                json!({"aweme_detail": {"aweme_id": "711"}}),
            )],
        ),
    ])
    .await;
    let client =
        test_client_mobile(server.base(), "/app/register", "/app/detail").expect("client builds");
    let detail = client
        .get_video_detail("711", false)
        .await
        .expect("request folds");
    assert_eq!(detail.expect("app detail answers")["aweme_id"], "711");
    assert!(!client.story_detail_failed("711").await);
    assert_eq!(server.requests_for("/app/register").len(), 1);
    assert_eq!(server.requests_for("/app/detail").len(), 1);
}

/// Hostile: both aid candidates are deterministically Argus-rejected
/// (websign carried, no missing-uifid marker) — the detail folds to
/// `None` and the per-work + client-level signature verdicts are recorded.
#[tokio::test]
async fn get_video_detail_argus_rejection_accounts_signature() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        DETAIL_PATH,
        vec![MockResponse::argus(false)],
    )])
    .await;
    let client = test_client(server.base(), true).expect("client builds");
    let detail = client
        .get_video_detail("711", false)
        .await
        .expect("deterministic rejection is not an exception");
    assert!(detail.is_none());
    assert!(client.detail_signature_rejected("711").await);
    assert!(
        client.websign_rejected(),
        "the client-level flag records it"
    );
    assert_eq!(
        client.detail_failure_reason("711").await,
        item_reasons::FAIL_SIGNATURE_REJECTED
    );
    assert_eq!(server.requests_for(DETAIL_PATH).len(), 2);
}

// ---------------------------------------------------------------------------
// get_user_post / get_user_like
// ---------------------------------------------------------------------------

/// Positive: the post page's exact parameter set and the normalized page.
#[tokio::test]
async fn get_user_post_params_and_pagination() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/aweme/post/",
        vec![MockResponse::ok(
            json!({"aweme_list": [{"aweme_id": "1"}], "has_more": 1, "max_cursor": 9}),
        )],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_post(SEC_UID, 5, 18)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert!(page.has_more);
    assert_eq!(page.max_cursor, 9);
    assert!(!page.pagination_missing);
    let request = server.first_request_for("/aweme/v1/web/aweme/post/");
    for (key, expected) in [
        ("sec_user_id", SEC_UID.to_owned()),
        ("max_cursor", "5".to_owned()),
        ("count", "18".to_owned()),
        ("locate_query", "false".to_owned()),
        ("show_live_replay_strategy", "1".to_owned()),
        ("need_time_list", "1".to_owned()),
        ("time_list_query", "0".to_owned()),
        ("cut_version", "1".to_owned()),
        ("publish_video_strategy_type", "2".to_owned()),
    ] {
        assert_eq!(
            request.query_value(key).as_deref(),
            Some(expected.as_str()),
            "param {key}"
        );
    }
}

/// Hostile: a guest session's bare `{"status_code": 0}` past page one is
/// marked `pagination_missing` — the walk must fail loudly instead of
/// reading an early end; on page zero the same shape stays unmarked.
#[tokio::test]
async fn get_user_post_guest_pagination_missing() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/aweme/post/",
        vec![MockResponse::ok(json!({}))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_post(SEC_UID, 5, 18)
        .await
        .expect("request folds");
    assert!(page.pagination_missing, "cursor 5 without a list");
    assert!(page.items.is_empty());
    let page = client
        .get_user_post(SEC_UID, 0, 18)
        .await
        .expect("request folds");
    assert!(!page.pagination_missing, "the first page may be empty");
}

/// Positive + hostile: the like page answers `aweme_list`; a present-but-
/// null list marks `items_missing` (the 0.11.2 gotcha the reference pins).
#[tokio::test]
async fn get_user_like_answers_and_marks_null_lists() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/aweme/favorite/",
        vec![
            MockResponse::ok(json!({"aweme_list": [{"aweme_id": "1"}]})),
            MockResponse::ok(json!({"aweme_list": null})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_like(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert!(!page.items_missing);
    let page = client
        .get_user_like(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert!(page.items_missing, "an explicit null is not an empty list");
    assert!(page.items.is_empty());
    let request = server.first_request_for("/aweme/v1/web/aweme/favorite/");
    assert_eq!(request.query_value("sec_user_id").as_deref(), Some(SEC_UID));
}

// ---------------------------------------------------------------------------
// get_user_mix / get_user_series
// ---------------------------------------------------------------------------

/// Positive: the author page's collections are `mix/list` ∪ `series/list`
/// — the first page merges the series entries, reshaped into mix form and
/// deduped.
#[tokio::test]
async fn get_user_mix_merges_series_into_first_page() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/mix/list/",
            vec![MockResponse::ok(
                json!({"mix_infos": [{"mix_info": {"mix_id": "m1"}}], "has_more": 0}),
            )],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/series/list/",
            vec![MockResponse::ok(json!({
                "series_infos": [{
                    "series_id": "s1", "series_name": "合集S",
                    "stats": {"episode_count": 2}
                }],
                "has_more": 0
            }))],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_mix(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 2, "both sides merged");
    assert_eq!(page.items[1]["mix_id"], "s1", "series reshaped as mix");
    assert_eq!(page.items[1]["mix_name"], "合集S");
    assert_eq!(page.items[1]["statis"]["episode_count"], 2);
    assert_eq!(page.incomplete_reason, None);
    assert_eq!(server.requests_for("/aweme/v1/web/mix/list/").len(), 1);
    assert_eq!(server.requests_for("/aweme/v1/web/series/list/").len(), 1);
    let request = server.first_request_for("/aweme/v1/web/series/list/");
    assert_eq!(request.query_value("read_new_mix").as_deref(), Some("true"));
    assert_eq!(
        request.query_value("req_from").as_deref(),
        Some("channel_pc_web")
    );
}

/// Hostile shape: a null `mix_infos` on a healthy page is "no public
/// collections", not a failure — `items_missing` must be cleared.
#[tokio::test]
async fn get_user_mix_null_mix_infos_is_not_missing() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/mix/list/",
            vec![MockResponse::ok(json!({"mix_infos": null, "has_more": 0}))],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/series/list/",
            vec![MockResponse::ok(json!({"has_more": 0}))],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_mix(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert!(!page.items_missing, "null on a healthy page is not missing");
    assert!(page.items.is_empty());
    assert!(!page_request_failed(&page));
}

/// Hostile: `mix/list` is deterministically rejected but `series/list`
/// has content — the merged page hands over the partial list with an
/// incomplete reason; both failing hands over the failure page itself.
#[tokio::test]
async fn get_user_mix_failed_side_keeps_the_other() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/mix/list/",
            vec![MockResponse::argus(true)],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/series/list/",
            vec![MockResponse::ok(
                json!({"series_infos": [{"series_id": "s1"}], "has_more": 0}),
            )],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_mix(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1, "the series side survives");
    assert_eq!(page.items[0]["mix_id"], "s1");
    assert!(page.incomplete_reason.is_some());
    // Both sides rejected: the failure page itself is handed over.
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/mix/list/",
            vec![MockResponse::argus(true)],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/series/list/",
            vec![MockResponse::argus(true)],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_mix(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert!(page.failure.is_some(), "the rejection classification rides");
    // Reference-identical shape: the walk's own failure page is handed
    // over (`return series_failure`) — its `incomplete_reason` stays
    // unset on this path; the labeled main page was discarded.
}

/// The series walk paginates on the raw `cursor` anchor and stops at a
/// non-advancing cursor (hostile: `has_more` stuck on).
#[tokio::test]
async fn get_user_series_walk_advances_on_the_raw_cursor() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/mix/list/",
            vec![MockResponse::ok(json!({"has_more": 0}))],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/series/list/",
            vec![
                MockResponse::ok(json!({
                    "series_infos": [{"series_id": "s1"}], "has_more": 1, "cursor": 100
                })),
                MockResponse::ok(json!({"series_infos": [], "has_more": 1, "cursor": 100})),
            ],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_mix(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1, "the advancing page merged");
    assert!(
        page.incomplete_reason.is_some(),
        "the stuck cursor is flagged"
    );
    assert_eq!(server.requests_for("/aweme/v1/web/series/list/").len(), 2);
}

// ---------------------------------------------------------------------------
// get_following_page
// ---------------------------------------------------------------------------

/// Positive: the following list's parameter set, the time cursors riding
/// the normalized page, and the `followings`/`user_list` response keys.
#[tokio::test]
async fn get_following_page_params_and_time_cursors() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/following/list/",
        vec![MockResponse::ok(json!({
            "followings": [{"sec_uid": "u1"}],
            "min_time": 300, "max_time": 500, "has_more": 1
        }))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_following_page(SEC_UID, 500, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.min_time, 300, "the next request's max_time");
    assert_eq!(page.max_time_resp, 500);
    let request = server.first_request_for("/aweme/v1/web/user/following/list/");
    for (key, expected) in [
        ("user_id", SEC_UID.to_owned()),
        ("sec_user_id", SEC_UID.to_owned()),
        ("offset", "0".to_owned()),
        ("count", "20".to_owned()),
        ("source_type", "1".to_owned()),
        ("gps_access", "0".to_owned()),
        ("address_book_access", "0".to_owned()),
        ("min_change", "0".to_owned()),
        ("max_time", "500".to_owned()),
    ] {
        assert_eq!(
            request.query_value(key).as_deref(),
            Some(expected.as_str()),
            "param {key}"
        );
    }
    // `max_time` only rides the request past page one (the reference's
    // `if max_time > 0`).
    client
        .get_following_page(SEC_UID, 0, 20)
        .await
        .expect("folds");
    let second = server.requests_for("/aweme/v1/web/user/following/list/")[1].clone();
    assert!(
        second.query_value("max_time").is_none(),
        "page one has none"
    );
    // The `user_list` response key answers too (the third response key).
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/following/list/",
        vec![MockResponse::ok(json!({"user_list": [{"sec_uid": "u2"}]}))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_following_page(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1, "user_list is a live candidate key");
}

/// Hostile: risk-control exhaustion folds to the empty raw — the page is
/// a request failure, not an early end.
#[tokio::test]
async fn get_following_page_exhausted_is_a_failed_page() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/following/list/",
        vec![MockResponse::Status(429, "rate limited".to_owned())],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_following_page(SEC_UID, 0, 20)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert!(page_request_failed(&page), "empty raw is a failure");
    assert_eq!(
        server
            .requests_for("/aweme/v1/web/user/following/list/")
            .len(),
        3
    );
}

// ---------------------------------------------------------------------------
// get_user_collection (and the collect family)
// ---------------------------------------------------------------------------

/// Positive: the account collection is a form-encoded POST whose cursor
/// rides the request body, with the self-collection Referer.
#[tokio::test]
async fn get_user_collection_posts_form_body_with_referer() {
    let server = spawn_mock(vec![MockRoute::new(
        "POST",
        "/aweme/v1/web/aweme/listcollection/",
        vec![MockResponse::ok(
            json!({"aweme_list": [{"aweme_id": "a1"}]}),
        )],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collection("", 7, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let request = server.first_request_for("/aweme/v1/web/aweme/listcollection/");
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.body, "count=20&cursor=7",
        "cursor lives in the body"
    );
    let headers = request.headers.to_ascii_lowercase();
    assert!(
        headers.contains("referer: https://www.douyin.com/user/self?showtab=favorite_collection"),
        "the self-collection referer rides the request"
    );
    assert!(
        headers.contains("content-type: application/x-www-form-urlencoded"),
        "the form content type rides the request"
    );
    assert_eq!(
        request
            .query_value("publish_video_strategy_type")
            .as_deref(),
        Some("2")
    );
}

/// Hostile: a foreign `sec_uid` short-circuits to the "not applicable"
/// page (no request at all); a deterministic rejection classifies on the
/// page.
#[tokio::test]
async fn get_user_collection_guard_and_rejection() {
    let server = spawn_mock(vec![]).await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collection("MS4foreign", 0, 20)
        .await
        .expect("the guard is not an exception");
    assert!(page.items.is_empty());
    assert!(
        !page_request_failed(&page),
        "not-applicable is not a failure"
    );
    assert_eq!(
        server.total_requests(),
        0,
        "the guard never reaches the wire"
    );

    let server = spawn_mock(vec![MockRoute::new(
        "POST",
        "/aweme/v1/web/aweme/listcollection/",
        vec![MockResponse::argus(true)],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collection("", 0, 20)
        .await
        .expect("request folds");
    assert!(page.failure.is_some(), "the Argus classification rides");
    assert!(page.failure.expect("classified").uifid_missing);
}

/// Positive + hostile: the custom collect folders list; the guard mirrors
/// the collection guard.
#[tokio::test]
async fn get_user_collects_lists_folders() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/collects/list/",
        vec![
            MockResponse::ok(json!({"collects_list": [{"collects_id": "c1"}]})),
            MockResponse::argus(true),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collects("", 3, 10)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let request = server.first_request_for("/aweme/v1/web/collects/list/");
    assert_eq!(request.query_value("cursor").as_deref(), Some("3"));
    assert_eq!(
        request.query_value("version_code").as_deref(),
        Some("170400")
    );
    assert_eq!(
        request.query_value("version_name").as_deref(),
        Some("17.4.0")
    );
    let page = client
        .get_user_collects("", 3, 10)
        .await
        .expect("request folds");
    assert!(page.failure.is_some(), "the rejection classifies");
    // The guard (hostile, no wire traffic).
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collects("MS4foreign", 0, 10)
        .await
        .expect("the guard is not an exception");
    assert!(page.items.is_empty());
    assert!(!page_request_failed(&page));
}

/// Positive + hostile: one custom folder's works page; an exhausted fetch
/// folds to the empty raw.
#[tokio::test]
async fn get_collect_aweme_lists_folder_works() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/collects/video/list/",
        vec![
            MockResponse::ok(json!({"aweme_list": [{"aweme_id": "a1"}]})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_collect_aweme("f1", 0, 10)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let request = server.first_request_for("/aweme/v1/web/collects/video/list/");
    assert_eq!(request.query_value("collects_id").as_deref(), Some("f1"));
    let page = client
        .get_collect_aweme("f1", 0, 10)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert!(page_request_failed(&page), "exhausted folds to empty raw");
    assert_eq!(
        server
            .requests_for("/aweme/v1/web/collects/video/list/")
            .len(),
        4,
        "1 (ok) + 3 (empty-200 retries)"
    );
}

/// Positive + hostile: the collected-collections list and its guard.
#[tokio::test]
async fn get_user_collect_mix_lists_collections() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/mix/listcollection/",
        vec![MockResponse::ok(json!({"mix_infos": [{"mix_id": "cm1"}]}))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collect_mix("", 0, 12)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_user_collect_mix("MS4foreign", 0, 12)
        .await
        .expect("the guard is not an exception");
    assert!(page.items.is_empty());
    assert!(!page_request_failed(&page));
    assert_eq!(
        server.total_requests(),
        1,
        "only the positive call went out"
    );
}

// ---------------------------------------------------------------------------
// get_user_info / get_user_info_via_page / get_self_info
// ---------------------------------------------------------------------------

/// Positive + hostile: the other-user profile reads `user`; an exhausted
/// fetch answers `None`.
#[tokio::test]
async fn get_user_info_reads_user() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/profile/other/",
        vec![
            MockResponse::ok(json!({"user": {"sec_uid": "MS4u1"}})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let user = client
        .get_user_info(SEC_UID)
        .await
        .expect("request folds")
        .expect("user answered");
    assert_eq!(user["sec_uid"], "MS4u1");
    let request = server.first_request_for("/aweme/v1/web/user/profile/other/");
    assert_eq!(request.query_value("sec_user_id").as_deref(), Some(SEC_UID));
    let user = client.get_user_info(SEC_UID).await.expect("request folds");
    assert!(user.is_none(), "empty after retries answers None");
}

/// Positive (bridge): the profile travels the page channel with the
/// `sec_user_id` parameter. Hostile: without a bridge the endpoint
/// answers `None` without reaching the wire.
#[tokio::test]
async fn get_user_info_via_page_uses_the_bridge() {
    let server = spawn_mock(vec![]).await;
    let bridge = MockBridge::new(vec![Ok(BridgeResult {
        http_status: 200,
        body: Some(json!({"status_code": 0, "user": {"sec_uid": "MS4b1"}})),
        text: String::new(),
    })]);
    let client = client_with_bridge(server.base(), bridge.clone()).expect("client builds");
    let user = client
        .get_user_info_via_page(SEC_UID)
        .await
        .expect("request folds")
        .expect("user answered");
    assert_eq!(user["sec_uid"], "MS4b1");
    let fetches = bridge.fetches();
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0].0, "GET");
    assert_eq!(fetches[0].1, "/aweme/v1/web/user/profile/other/");
    assert!(fetches[0].2.contains(&format!("sec_user_id={SEC_UID}")));
    assert_eq!(fetches[0].3, None);
    assert_eq!(server.total_requests(), 0, "the bridge bypasses the wire");

    let plain = test_client(server.base(), false).expect("client builds");
    let user = plain
        .get_user_info_via_page(SEC_UID)
        .await
        .expect("no bridge is not an exception");
    assert!(user.is_none());
}

/// Positive + hostile: the own profile reads `profile/self` (no
/// `sec_user_id` parameter) and surfaces the login-required rejection.
#[tokio::test]
async fn get_self_info_reads_profile_self() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/user/profile/self/",
        vec![
            MockResponse::ok(json!({"user": {"sec_uid": "MS4me"}})),
            MockResponse::ok(json!({"status_code": 8, "status_msg": "用户未登录"})),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let user = client
        .get_self_info()
        .await
        .expect("request folds")
        .expect("user answered");
    assert_eq!(user["sec_uid"], "MS4me");
    let request = server.first_request_for("/aweme/v1/web/user/profile/self/");
    assert!(
        request.query_value("sec_user_id").is_none(),
        "profile/self identifies from the session"
    );
    let result = client.get_self_info().await;
    match result {
        Err(ApiClientError::LoginRequired(error)) => {
            assert_eq!(error.status_code, 8);
            assert_eq!(error.status_msg, "用户未登录");
        }
        other => panic!("login required raised, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// get_mix_detail / get_mix_aweme / get_music_detail / get_music_aweme
// ---------------------------------------------------------------------------

/// Positive + hostile: the mix detail reads the `mix_info`/`mix_detail`
/// or-chain; an exhausted fetch answers `None`.
#[tokio::test]
async fn get_mix_detail_reads_the_or_chain() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/mix/detail/",
        vec![
            MockResponse::ok(json!({"mix_info": {"mix_id": "m9"}})),
            MockResponse::ok(json!({"mix_detail": {"mix_id": "m8"}})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let mix = client
        .get_mix_detail("m9")
        .await
        .expect("request folds")
        .expect("answered");
    assert_eq!(mix["mix_id"], "m9");
    let mix = client
        .get_mix_detail("m8")
        .await
        .expect("request folds")
        .expect("answered");
    assert_eq!(mix["mix_id"], "m8", "the second or-chain key answers");
    let mix = client.get_mix_detail("m8").await.expect("request folds");
    assert!(mix.is_none(), "exhausted answers None");
    let request = server.first_request_for("/aweme/v1/web/mix/detail/");
    assert_eq!(request.query_value("mix_id").as_deref(), Some("m9"));
}

/// Positive + hostile: one page of a collection's works; a deterministic
/// rejection classifies on the page.
#[tokio::test]
async fn get_mix_aweme_pages_and_classifies() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/mix/aweme/",
        vec![
            MockResponse::ok(
                json!({"aweme_list": [{"aweme_id": "a1"}], "has_more": 1, "max_cursor": 4}),
            ),
            MockResponse::argus(true),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_mix_aweme("m1", 0, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert!(page.has_more);
    assert_eq!(page.max_cursor, 4);
    let request = server.first_request_for("/aweme/v1/web/mix/aweme/");
    assert_eq!(request.query_value("mix_id").as_deref(), Some("m1"));
    assert_eq!(request.query_value("cursor").as_deref(), Some("0"));
    let page = client
        .get_mix_aweme("m1", 0, 20)
        .await
        .expect("request folds");
    let failure = page.failure.expect("the rejection classifies");
    assert_eq!(failure.status, 403);
    assert!(failure.uifid_missing);
    assert!(!failure.websign_rejected);
    assert!(!failure.via_bridge);
}

/// Positive + hostile: the music detail reads the or-chain; an exhausted
/// fetch answers `None`.
#[tokio::test]
async fn get_music_detail_reads_the_or_chain() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/music/detail/",
        vec![
            MockResponse::ok(json!({"music_info": {"mid": "mu1"}})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let music = client
        .get_music_detail("mu1")
        .await
        .expect("request folds")
        .expect("answered");
    assert_eq!(music["mid"], "mu1");
    let request = server.first_request_for("/aweme/v1/web/music/detail/");
    assert_eq!(request.query_value("music_id").as_deref(), Some("mu1"));
    let music = client.get_music_detail("mu1").await.expect("request folds");
    assert!(music.is_none());
}

/// Positive + hostile: one page of a music's works.
#[tokio::test]
async fn get_music_aweme_pages() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/music/aweme/",
        vec![
            MockResponse::ok(json!({"aweme_list": [{"aweme_id": "a1"}], "has_more": 0})),
            MockResponse::Status(404, "gone".to_owned()),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_music_aweme("mu1", 2, 20)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    assert!(!page.has_more);
    let request = server.first_request_for("/aweme/v1/web/music/aweme/");
    assert_eq!(request.query_value("music_id").as_deref(), Some("mu1"));
    assert_eq!(request.query_value("cursor").as_deref(), Some("2"));
    let page = client
        .get_music_aweme("mu1", 2, 20)
        .await
        .expect("request folds");
    assert!(page.items.is_empty(), "terminal 404 folds to the empty raw");
}

// ---------------------------------------------------------------------------
// get_live_room_info / get_live_replay_episode / get_live_replay_info
// ---------------------------------------------------------------------------

/// Positive: the web rid travels the enter endpoint (with the live
/// Referer/Origin); hostile: the API failing over to the room page's SSR
/// flight data, and both failing answers `None`.
#[tokio::test]
async fn get_live_room_info_web_rid_and_ssr_fallback() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/webcast/room/web/enter/",
        vec![MockResponse::ok(json!({
            "data": {"room": {"id": "r1"}, "user": {"nick": "n"}}
        }))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let info = client
        .get_live_room_info("abc", "", "web_rid")
        .await
        .expect("request folds")
        .expect("room answered");
    assert_eq!(info.room["id"], "r1");
    assert_eq!(info.user["nick"], "n");
    let request = server.first_request_for("/webcast/room/web/enter/");
    assert_eq!(request.query_value("web_rid").as_deref(), Some("abc"));
    assert_eq!(
        request.query_value("app_name").as_deref(),
        Some("douyin_web")
    );
    let headers = request.headers.to_ascii_lowercase();
    assert!(headers.contains("referer: https://live.douyin.com/"));
    assert!(headers.contains("origin: https://live.douyin.com"));

    // Hostile: the API is unavailable — the room page's SSR flight data
    // answers instead.
    let flight = "0001:{\"room\":{\"stream_url\":{},\"owner\":{\"web_rid\":\"abc\"}}}";
    let flight_arg = serde_json::to_string(flight).expect("encodes");
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/webcast/room/web/enter/",
            vec![MockResponse::Status(404, "unavailable".to_owned())],
        ),
        MockRoute::new(
            "GET",
            "/abc",
            vec![MockResponse::Html(format!(
                "<html><script>self.__pace_f.push([1,{flight_arg}])</script></html>"
            ))],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let info = client
        .get_live_room_info("abc", "", "web_rid")
        .await
        .expect("request folds")
        .expect("the SSR fallback answers");
    assert_eq!(info.raw["source"], "live_page_ssr");
    assert_eq!(info.user["web_rid"], "abc");

    // Hostile: both channels unavailable — `None`.
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/webcast/room/web/enter/",
            vec![MockResponse::Status(404, "unavailable".to_owned())],
        ),
        MockRoute::new(
            "GET",
            "/abc",
            vec![MockResponse::Html("<html></html>".to_owned())],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let info = client
        .get_live_room_info("abc", "", "web_rid")
        .await
        .expect("request folds");
    assert!(info.is_none());
}

/// Positive: the internal room id travels the reflow endpoint with its
/// app parameter set.
#[tokio::test]
async fn get_live_room_info_room_id_uses_reflow() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/webcast/room/reflow/info/",
        vec![MockResponse::ok(json!({
            "data": {"room": {"id": "r9"}, "user": {"nick": "n"}}
        }))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let info = client
        .get_live_room_info("999", SEC_UID, "room_id")
        .await
        .expect("request folds")
        .expect("room answered");
    assert_eq!(info.room["id"], "r9");
    let request = server.first_request_for("/webcast/room/reflow/info/");
    assert_eq!(request.query_value("room_id").as_deref(), Some("999"));
    assert_eq!(request.query_value("sec_user_id").as_deref(), Some(SEC_UID));
    assert_eq!(request.query_value("app_id").as_deref(), Some("1128"));
    assert_eq!(
        request.query_value("version_code").as_deref(),
        Some("99.99.99")
    );
}

/// Positive + hostile: the replay episode reads the nested episode keys;
/// an exhausted fetch answers `None`.
#[tokio::test]
async fn get_live_replay_episode_reads_nested_keys() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/show/episode/enter/",
        vec![
            MockResponse::ok(json!({"data": {"episode": {"episode_id": "e1", "room_id": "r1"}}})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let episode = client
        .get_live_replay_episode("e1")
        .await
        .expect("request folds")
        .expect("episode answered");
    assert_eq!(episode["room_id"], "r1");
    let request = server.first_request_for("/aweme/v1/web/show/episode/enter/");
    assert_eq!(request.query_value("episode_id").as_deref(), Some("e1"));
    let episode = client
        .get_live_replay_episode("e1")
        .await
        .expect("request folds");
    assert!(episode.is_none());
}

/// Positive + hostile: the replay entry matches by `episode_id_str` (no
/// replay id); a non-matching replay id answers `None`.
#[tokio::test]
async fn get_live_replay_info_matches_the_candidates() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/show/episode/replay_list/",
        vec![MockResponse::ok(json!({
            "data": {"replay": {"replay_id": "r9", "episode_id_str": "e1", "flv": "u"}}
        }))],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let replay = client
        .get_live_replay_info("e1", "r1", None)
        .await
        .expect("request folds")
        .expect("replay matched");
    assert_eq!(replay["flv"], "u");
    let request = server.first_request_for("/aweme/v1/web/show/episode/replay_list/");
    assert_eq!(request.query_value("episode_id").as_deref(), Some("e1"));
    assert_eq!(request.query_value("room_id").as_deref(), Some("r1"));
    assert!(request.query_value("replay_id").is_none());
    let replay = client
        .get_live_replay_info("e1", "r1", Some("zz"))
        .await
        .expect("request folds");
    assert!(replay.is_none(), "a foreign replay id matches nothing");
}

// ---------------------------------------------------------------------------
// get_hot_search_board / search_aweme
// ---------------------------------------------------------------------------

/// Positive + hostile: the board reads `data.word_list`; risk-control
/// exhaustion answers the empty board.
#[tokio::test]
async fn get_hot_search_board_reads_word_list() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/hot/search/list/",
        vec![
            MockResponse::ok(json!({"data": {"word_list": [{"word": "w1"}, {"word": "w2"}]}})),
            MockResponse::Status(429, "rate limited".to_owned()),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client.get_hot_search_board().await.expect("request folds");
    assert_eq!(page.items.len(), 2);
    assert!(!page.has_more);
    let request = server.first_request_for("/aweme/v1/web/hot/search/list/");
    assert_eq!(request.query_value("detail_list").as_deref(), Some("1"));
    assert_eq!(request.query_value("source").as_deref(), Some("6"));
    let page = client.get_hot_search_board().await.expect("request folds");
    assert!(page.items.is_empty(), "exhausted folds to the empty board");
}

/// Positive + hostile: search flattens `data[].aweme_info`, reads the
/// cursor/offset pagination anchor and the filter flags; a terminal
/// status answers the empty result.
#[tokio::test]
async fn search_aweme_flattens_and_paginates() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/general/search/single/",
        vec![
            MockResponse::ok(json!({
                "data": [{"aweme_info": {"aweme_id": "1"}}, {"junk": 1}],
                "has_more": 1,
                "cursor": 20
            })),
            MockResponse::Status(404, "blocked".to_owned()),
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .search_aweme("hello", 0, 10, 2, 0)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1, "non-aweme rows drop out");
    assert!(page.has_more);
    assert_eq!(page.max_cursor, 20);
    let request = server.first_request_for("/aweme/v1/web/general/search/single/");
    assert_eq!(request.query_value("keyword").as_deref(), Some("hello"));
    assert_eq!(
        request.query_value("search_channel").as_deref(),
        Some("aweme_video_web")
    );
    assert_eq!(request.query_value("sort_type").as_deref(), Some("2"));
    assert_eq!(
        request.query_value("is_filter_search").as_deref(),
        Some("1"),
        "any filter set flags the filtered search"
    );
    let page = client
        .search_aweme("hello", 0, 10, 0, 0)
        .await
        .expect("request folds");
    assert!(page.items.is_empty(), "the terminal status folds to empty");
}

// ---------------------------------------------------------------------------
// get_aweme_comments / get_aweme_comment_replies
// ---------------------------------------------------------------------------

/// Positive: the comment page reads `comments`; with `include_replies`
/// each comment carrying replies triggers the sub-request and the
/// `_replies` attach.
#[tokio::test]
async fn get_aweme_comments_attaches_replies() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/comment/list/",
            vec![MockResponse::ok(json!({
                "comments": [
                    {"cid": "c1", "reply_comment_total": 2},
                    {"cid": "c2", "reply_comment_total": 0}
                ]
            }))],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/comment/list/reply/",
            vec![MockResponse::ok(json!({"comments": [{"cid": "r1"}]}))],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, true)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 2);
    assert_eq!(
        page.items[0]["_replies"]
            .as_array()
            .expect("attached")
            .len(),
        1
    );
    assert!(
        page.items[1].get("_replies").is_none(),
        "no reply total, no sub-request"
    );
    let reply = server.first_request_for("/aweme/v1/web/comment/list/reply/");
    assert_eq!(reply.query_value("item_id").as_deref(), Some("711"));
    assert_eq!(reply.query_value("comment_id").as_deref(), Some("c1"));
    let request = server.first_request_for("/aweme/v1/web/comment/list/");
    assert_eq!(request.query_value("aweme_id").as_deref(), Some("711"));
    assert_eq!(request.query_value("item_type").as_deref(), Some("0"));
}

/// Hostile: the reply sub-request failing (login required) is swallowed —
/// the comment page stays usable without the `_replies`.
#[tokio::test]
async fn get_aweme_comments_swallows_reply_failures() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/aweme/v1/web/comment/list/",
            vec![MockResponse::ok(
                json!({"comments": [{"cid": "c1", "reply_comment_total": 2}]}),
            )],
        ),
        MockRoute::new(
            "GET",
            "/aweme/v1/web/comment/list/reply/",
            vec![MockResponse::ok(json!({"status_code": 2483}))],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comments("711", 0, 20, true)
        .await
        .expect("the reply failure never surfaces");
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].get("_replies").is_none());
}

/// Positive + hostile: the reply page reads `comments` with its own
/// parameter set; an exhausted fetch folds to the empty raw.
#[tokio::test]
async fn get_aweme_comment_replies_page() {
    let server = spawn_mock(vec![MockRoute::new(
        "GET",
        "/aweme/v1/web/comment/list/reply/",
        vec![
            MockResponse::ok(json!({"comments": [{"cid": "r1"}]})),
            MockResponse::Empty200,
        ],
    )])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let page = client
        .get_aweme_comment_replies("711", "c1", 4, 9)
        .await
        .expect("request folds");
    assert_eq!(page.items.len(), 1);
    let request = server.first_request_for("/aweme/v1/web/comment/list/reply/");
    assert_eq!(request.query_value("item_id").as_deref(), Some("711"));
    assert_eq!(request.query_value("comment_id").as_deref(), Some("c1"));
    assert_eq!(request.query_value("cursor").as_deref(), Some("4"));
    assert_eq!(request.query_value("count").as_deref(), Some("9"));
    let page = client
        .get_aweme_comment_replies("711", "c1", 4, 9)
        .await
        .expect("request folds");
    assert!(page.items.is_empty());
    assert!(page_request_failed(&page));
}

// ---------------------------------------------------------------------------
// resolve_short_url
// ---------------------------------------------------------------------------

/// Positive: the 302 chain resolves to the final URL (relative `Location`
/// hops join against the request URL). Hostile: a terminal HTTP failure
/// answers `None`, and a redirect loop burns the hop budget and answers
/// `None`.
#[tokio::test]
async fn resolve_short_url_follows_the_chain() {
    let server = spawn_mock(vec![
        MockRoute::new(
            "GET",
            "/s/short1",
            vec![MockResponse::Redirect("/video/711".to_owned())],
        ),
        MockRoute::new(
            "GET",
            "/video/711",
            vec![MockResponse::Status(200, "final page".to_owned())],
        ),
        MockRoute::new(
            "GET",
            "/s/loop",
            vec![MockResponse::Redirect("/s/loop".to_owned())],
        ),
    ])
    .await;
    let client = test_client(server.base(), false).expect("client builds");
    let resolved = client
        .resolve_short_url(&format!("{}/s/short1", server.base()))
        .await
        .expect("the chain resolves");
    assert!(resolved.contains("/video/711"), "got {resolved:?}");

    // Hostile: the terminal is an HTTP failure — None, not the error page.
    let resolved = client
        .resolve_short_url(&format!("{}/s/dead", server.base()))
        .await;
    assert!(resolved.is_none(), "an unmatched 404 answers None");

    // Hostile: the redirect loop exhausts the hop budget.
    let resolved = client
        .resolve_short_url(&format!("{}/s/loop", server.base()))
        .await;
    assert!(resolved.is_none(), "the hop budget stops the loop");
    assert_eq!(
        server.requests_for("/s/loop").len(),
        10,
        "aiohttp's default max_redirects"
    );
}
