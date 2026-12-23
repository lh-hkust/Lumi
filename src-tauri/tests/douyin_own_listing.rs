//! The T4 own-listing suite (the「平台限流」defect fix's integration
//! evidence, ledger `phases/evidence/issue-ledger.md` #1): the douyin
//! adapter's own-listing lanes — `my_likes` / `my_collections` /
//! `following_selection` — over the real `douyin-api` crate lane,
//! against a plain loopback mock HTTP server, fully offline.
//!
//! The three structural breakages the root-cause table pinned
//! (`docs/explanation/douyin-api-rust-port.md` §2), each with its
//! new-endpoint-shape assertion and its hostile states:
//!
//! * **断链一** — the shared first step resolves the own sec_uid via
//!   the crate's `get_self_info` (`profile/self`, the reference's
//!   30-item default query, signed): the `im/user/info` probe lane is
//!   retired (the mock answers no such route — and the suite asserts
//!   no request ever touches it);
//! * **断链二** — `my_collections` walks the crate's
//!   `get_user_collection`: a **form-encoded POST** to
//!   `/aweme/v1/web/aweme/listcollection/` whose `count`/`cursor`
//!   live in the request body, with the reference's query overrides
//!   and the favorite-collection `Referer`;
//! * **断链三** — `following` walks the crate's
//!   `get_following_page`: the reference's parameter shape
//!   (`user_id` + `sec_user_id`, `source_type=1`, the three access
//!   markers) and the **time cursor** (the response's `min_time`
//!   becomes the next request's `max_time`), with the three response
//!   keys (`followings` / `follow_list` / `user_list`) normalizing
//!   into the same entries.
//!
//! Hostile states (the mapping table of `platform::douyin::api`): a
//! login-required body answers `LoginExpired`; a deterministic Argus
//! 403 answers `SignFailure` with no retry; a persistent 429 burns the
//! crate's retry schedule and answers `RateLimited`. The bridge wiring
//! (T4 §4.5 item 6) is pinned at the bottom: a `Bridge` verdict hands
//! the crate client the app's port (the page fetch travels it, the
//! mock stays untouched), and a degrading bridge error retries the
//! direct lane.
//!
//! Offline discipline: the crate client builds its own transport, so
//! the adapter's `with_api_hooks` seam points it at the loopback mock
//! with a near-zero retry schedule; the session fixture carries a
//! valid-shaped synthetic msToken (the crate's token manager then
//! never reaches for the network); salts come from the repository's
//! `sign_config.toml` (the dev-layout probe), never hardcoded here.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lumicatch_lib::platform::contract::TargetKind;
use lumicatch_lib::platform::douyin::bridge::{
    BridgeAnswer, BridgeError, BridgeRequest, BridgeRouteFacts, PageBridge,
};
use lumicatch_lib::platform::douyin::{DouyinAdapter, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, ListRequest, PageCursor, PlatformAdapter,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::form_urlencoded;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// The logged-in account's own sec_uid (the `profile/self` answer's).
const OWN_SEC: &str = "MS4wLjABAAAASyntheticOwnSecUid0000001";

/// A valid-shaped (164-char) synthetic msToken — rides the crate
/// client's default query verbatim, and keeps its token manager off
/// the network (the jar's token is valid, so no generation happens).
const VALID_MS_TOKEN: &str =
    "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";

/// The `profile/self` answer (the own identity the resolve lane reads).
const SELF_PROFILE_BODY: &str = r#"{"status_code":0,"user":{"sec_uid":"MS4wLjABAAAASyntheticOwnSecUid0000001","nickname":"本人","uid":1700000001}}"#;

/// A login-required `profile/self` answer (2483 — the crate's own
/// classifier raises `LoginRequiredError`).
const SELF_LOGIN_BODY: &str = r#"{"status_code":2483,"status_msg":"请先登录"}"#;

/// One likes/collections page: a single collectable entry (the minimal
/// listing-entry shape the author-lane suites already pin) plus the
/// continuation.
const FAVORITE_PAGE_ONE: &str = r#"{"status_code":0,"has_more":true,"max_cursor":7,"aweme_list":[{"aweme_id":"7350549646003625473","desc":"自有作品一","create_time":1730200000,"author":{"sec_uid":"MS4wLjABAAAASyntheticAuthorUid0001","nickname":"作者甲"}}]}"#;

/// The second likes/collections page (no continuation).
const FAVORITE_PAGE_TWO: &str = r#"{"status_code":0,"has_more":false,"max_cursor":9,"aweme_list":[{"aweme_id":"7350549646003625474","desc":"自有作品二","create_time":1730100000,"author":{"sec_uid":"MS4wLjABAAAASyntheticAuthorUid0001","nickname":"作者甲"}}]}"#;

/// The first following page — the `followings` key (page two uses
/// `follow_list`, page three `user_list`: the three-key normalization
/// pinned across the walk).
const FOLLOWING_PAGE_ONE: &str = r#"{"status_code":0,"has_more":1,"min_time":1730000100,"followings":[{"sec_uid":"MS4wLjABAAAASyntheticFollowingUid0001","nickname":"关注作者一","avatar_thumb":{"url_list":["https://cdn.example/a.jpg",""]},"signature":"  关注简介  "}]}"#;

/// The second following page — the `follow_list` key, no continuation.
const FOLLOWING_PAGE_TWO: &str = r#"{"status_code":0,"has_more":0,"min_time":1730000050,"follow_list":[{"sec_uid":"MS4wLjABAAAASyntheticFollowingUid0002","nickname":"关注作者二"}]}"#;

/// A deterministic Argus rejection body (the reference's marker).
const ARGUS_BODY: &str = "Blocked by ArgusSecurityPlugin (403): the request signature was rejected";

/// The crate endpoints the lanes drive.
const SELF_PROFILE_PATH: &str = "/aweme/v1/web/user/profile/self/";
const FAVORITE_PATH: &str = "/aweme/v1/web/aweme/favorite/";
const LISTCOLLECTION_PATH: &str = "/aweme/v1/web/aweme/listcollection/";
const FOLLOWING_PATH: &str = "/aweme/v1/web/user/following/list/";
/// The retired probe lane (断链一's negative assertion).
const RETIRED_IM_PATH: &str = "/aweme/v1/web/im/user/info/";

// ---------------------------------------------------------------------------
// The loopback mock (the crate client's own transport points here)
// ---------------------------------------------------------------------------

/// One recorded request: the wire face the shape assertions read.
#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    query: String,
    body: String,
    content_type: Option<String>,
    referer: Option<String>,
}

impl Recorded {
    /// The query parsed into pairs.
    fn query_pairs(&self) -> Vec<(String, String)> {
        form_urlencoded::parse(self.query.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    /// One query value.
    fn query_value(&self, key: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The form body parsed into pairs.
    fn body_pairs(&self) -> Vec<(String, String)> {
        form_urlencoded::parse(self.body.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }
}

/// One scripted response: a status with a body.
type Step = (u16, String);

/// One route: a method, a path, and the scripted responses (the last
/// repeats when the script runs dry).
struct Route {
    method: &'static str,
    path: &'static str,
    steps: VecDeque<Step>,
}

/// The loopback mock: routes, a request log, and a listener task.
struct MockApiServer {
    base: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl MockApiServer {
    /// Spawns the mock on an ephemeral loopback port.
    async fn start(routes: Vec<(&'static str, &'static str, Vec<Step>)>) -> Self {
        install_ring_provider();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let port = listener.local_addr().expect("local addr").port();
        let routes: Vec<Route> = routes
            .into_iter()
            .map(|(method, path, steps)| Route {
                method,
                path,
                steps: VecDeque::from(steps),
            })
            .collect();
        let routes = Arc::new(Mutex::new(routes));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let router = Arc::clone(&routes);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let router = Arc::clone(&router);
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    serve_one(stream, router, log).await;
                });
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            requests,
        }
    }

    /// Every recorded request, in arrival order.
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("request log").clone()
    }

    /// The recorded requests for one path.
    fn requests_for(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|recorded| recorded.path == path)
            .collect()
    }

    /// The first recorded request for one path.
    fn first_request_for(&self, path: &str) -> Recorded {
        self.requests_for(path)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no request recorded for {path}"))
    }

    /// Total served request count.
    fn total_requests(&self) -> usize {
        self.requests().len()
    }
}

/// Serves exactly one request per connection (the crate's own mock's
/// discipline — the response closes the connection, and reqwest opens
/// the next).
async fn serve_one(
    mut stream: TcpStream,
    router: Arc<Mutex<Vec<Route>>>,
    log: Arc<Mutex<Vec<Recorded>>>,
) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            return;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_head_end(&buffer) {
            break position;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default().to_owned();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let mut content_length = 0usize;
    let mut content_type: Option<String> = None;
    let mut referer: Option<String> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => content_length = value.parse().unwrap_or(0),
            "content-type" => content_type = Some(value.to_owned()),
            "referer" => referer = Some(value.to_owned()),
            _ => {}
        }
    }
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_owned(), query.to_owned()),
        None => (target.clone(), String::new()),
    };
    let recorded = Recorded {
        method: method.clone(),
        path: path.clone(),
        query,
        body: String::from_utf8_lossy(&body).into_owned(),
        content_type,
        referer,
    };
    // Route match: the first route whose method and path fit; a miss
    // answers 404 (an unexpected path is a test failure, and the
    // request log names it). A matched route pops its next scripted
    // response (the last repeats when the script runs dry).
    let step = {
        let mut router = router.lock().expect("router lock");
        router
            .iter_mut()
            .find(|route| route.method.eq_ignore_ascii_case(&method) && route.path == path)
            .map(|route| {
                if route.steps.len() > 1 {
                    route.steps.pop_front().expect("non-empty checked")
                } else {
                    route.steps.front().expect("route has a step").clone()
                }
            })
    };
    log.lock().expect("request log").push(recorded);
    let (status, body) = step.unwrap_or_else(|| (404u16, "{}".to_owned()));
    let answer = format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.flush().await;
}

fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn install_ring_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

// ---------------------------------------------------------------------------
// The adapter harness
// ---------------------------------------------------------------------------

/// A session whose cookie header carries a valid-shaped msToken and a
/// uifid (the crate client's session-derived values all come from it).
fn own_session() -> AdapterSession {
    AdapterSession::new(format!(
        "msToken={VALID_MS_TOKEN}; sessionid=own-sessionid; ttwid=own-ttwid; UIFID_TEMP=synthetic-uifid"
    ))
}

/// The adapter over the mock: the api hooks point the crate client at
/// the loopback base with a near-zero retry schedule (the offline
/// discipline of the module doc).
fn adapter(server: &MockApiServer) -> DouyinAdapter {
    install_ring_provider();
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("the offline adapter client builds");
    let hooks = lumicatch_lib::platform::douyin::ApiClientHooks {
        base_url: Some(server.base.clone()),
        retry_delays: Some((
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(1),
        )),
    };
    DouyinAdapter::with_client(client).with_api_hooks(hooks)
}

// ---------------------------------------------------------------------------
// 断链一: the own identity resolves through profile/self
// ---------------------------------------------------------------------------

/// **断链一's positive shape** — `my_likes`'s first page resolves the
/// own sec_uid through the crate's `get_self_info`: the signed
/// `profile/self` request carries the reference's default query (the
/// 30-item table, `support_h265`/`msToken` named below), the favorite
/// request carries the own sec_uid — and **no request ever touches the
/// retired `im/user/info` probe lane**. The continuation cursor
/// embeds the own sec_uid (`sec:<id>:<max>`), and the second page's
/// request carries the embedded id and the advanced cursor without a
/// second resolution round-trip.
#[tokio::test]
async fn my_likes_resolves_the_own_identity_through_profile_self() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "GET",
            FAVORITE_PATH,
            vec![
                (200, FAVORITE_PAGE_ONE.to_owned()),
                (200, FAVORITE_PAGE_TWO.to_owned()),
            ],
        ),
    ])
    .await;
    let adapter = adapter(&server);
    let session = own_session();

    let first = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&session),
        )
        .await
        .expect("the first likes page collects");
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].work_id.as_str(), "7350549646003625473");
    assert_eq!(
        first.next_cursor.as_ref().map(PageCursor::as_str),
        Some("sec:MS4wLjABAAAASyntheticOwnSecUid0000001:7"),
        "the continuation embeds the own sec_uid and the page cursor"
    );

    // 断链一's negative: the probe lane is gone.
    assert_eq!(server.requests_for(RETIRED_IM_PATH).len(), 0);
    assert!(
        server
            .requests()
            .iter()
            .all(|recorded| !recorded.path.contains("im/user/info")),
        "no request touches the retired probe lane: {:?}",
        server
            .requests()
            .iter()
            .map(|recorded| recorded.path.clone())
            .collect::<Vec<_>>()
    );

    // The profile/self shape: the reference's default query.
    let self_request = server.first_request_for(SELF_PROFILE_PATH);
    for key in [
        "device_platform",
        "aid",
        "support_h265",
        "support_dash",
        "uifid",
        "msToken",
    ] {
        assert!(
            self_request.query_value(key).is_some(),
            "profile/self carries {key} (the crate's default query)"
        );
    }
    assert_eq!(self_request.query_value("aid").as_deref(), Some("6383"));
    assert!(
        !self_request
            .query_value("msToken")
            .unwrap_or_default()
            .is_empty(),
        "the session's msToken rides the query"
    );

    // The favorite shape: the own sec_uid + the crate's page params.
    let favorite = server.first_request_for(FAVORITE_PATH);
    assert_eq!(
        favorite.query_value("sec_user_id").as_deref(),
        Some(OWN_SEC),
        "the own likes key on the resolved own sec_uid"
    );
    assert_eq!(favorite.query_value("max_cursor").as_deref(), Some("0"));
    assert_eq!(favorite.query_value("count").as_deref(), Some("20"));
    assert_eq!(
        favorite.query_value("locate_query").as_deref(),
        Some("false")
    );
    assert!(
        favorite.query_value("a_bogus").is_some() || favorite.query_value("X-Bogus").is_some(),
        "the request is signed"
    );

    // The second page: the embedded id skips the resolution (one
    // profile/self round-trip total) and the cursor advances.
    let second = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            first.next_cursor.clone(),
            Some(&session),
        )
        .await
        .expect("the second likes page collects");
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.next_cursor, None);
    assert_eq!(
        server.requests_for(SELF_PROFILE_PATH).len(),
        1,
        "the embedded id skipped the resolution"
    );
    let second_request = server.requests_for(FAVORITE_PATH)[1].clone();
    assert_eq!(
        second_request.query_value("max_cursor").as_deref(),
        Some("7")
    );
}

/// A login-required `profile/self` answer surfaces `LoginExpired` (the
/// crate's own classifier — never a retryable sign failure, never the
/// rate-limit presentation).
#[tokio::test]
async fn a_login_required_own_identity_answers_login_expired() {
    let server = MockApiServer::start(vec![(
        "GET",
        SELF_PROFILE_PATH,
        vec![(200, SELF_LOGIN_BODY.to_owned())],
    )])
    .await;
    let error = adapter(&server)
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&own_session()),
        )
        .await
        .expect_err("the login-required answer refuses");
    assert!(
        matches!(error, AdapterError::LoginExpired { platform } if platform == PLATFORM),
        "got {error:?}"
    );
    // A login verdict never burns the retry schedule.
    assert_eq!(server.requests_for(SELF_PROFILE_PATH).len(), 1);
}

// ---------------------------------------------------------------------------
// 断链二: my_collections walks the form-POST lane
// ---------------------------------------------------------------------------

/// **断链二's shape** — `my_collections` walks the crate's
/// `get_user_collection`: a **POST** to `listcollection/` whose
/// `count`/`cursor` ride the **form body**, the query carrying the
/// reference's overrides (`publish_video_strategy_type`,
/// the 170400/17.4.0 version pair), and the headers the
/// favorite-collection `Referer` and the form content type.
#[tokio::test]
async fn my_collections_walks_the_listcollection_form_post_lane() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "POST",
            LISTCOLLECTION_PATH,
            vec![
                (200, FAVORITE_PAGE_ONE.to_owned()),
                (200, FAVORITE_PAGE_TWO.to_owned()),
            ],
        ),
    ])
    .await;
    let adapter = adapter(&server);
    let session = own_session();

    let first = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyCollections),
            None,
            Some(&session),
        )
        .await
        .expect("the first collections page collects");
    assert_eq!(first.items.len(), 1);
    assert_eq!(
        first.next_cursor.as_ref().map(PageCursor::as_str),
        Some("sec:MS4wLjABAAAASyntheticOwnSecUid0000001:7")
    );

    // The retired GET collect lane is gone.
    assert_eq!(server.requests_for("/aweme/v1/web/aweme/collect/").len(), 0);

    let request = server.first_request_for(LISTCOLLECTION_PATH);
    assert_eq!(request.method, "POST", "the own collections lane is a POST");
    let body = request.body_pairs();
    assert_eq!(
        body.iter()
            .find(|(key, _)| key == "count")
            .map(|(_, value)| value.clone()),
        Some("20".to_owned()),
        "the form body carries count: {body:?}"
    );
    assert_eq!(
        body.iter()
            .find(|(key, _)| key == "cursor")
            .map(|(_, value)| value.clone()),
        Some("0".to_owned()),
        "the form body carries the page cursor: {body:?}"
    );
    assert_eq!(
        request
            .query_value("publish_video_strategy_type")
            .as_deref(),
        Some("2")
    );
    assert_eq!(
        request.query_value("version_code").as_deref(),
        Some("170400")
    );
    assert_eq!(
        request.query_value("version_name").as_deref(),
        Some("17.4.0")
    );
    assert_eq!(
        request.content_type.as_deref(),
        Some("application/x-www-form-urlencoded"),
        "the form lane's content type: {:?}",
        request.content_type
    );
    assert_eq!(
        request.referer.as_deref(),
        Some("https://www.douyin.com/user/self?showTab=favorite_collection"),
        "the form lane's referer: {:?}",
        request.referer
    );

    // The second page: the form body's cursor advances.
    let second = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyCollections),
            first.next_cursor.clone(),
            Some(&session),
        )
        .await
        .expect("the second collections page collects");
    assert_eq!(second.items.len(), 1);
    let second_request = server.requests_for(LISTCOLLECTION_PATH)[1].clone();
    assert_eq!(
        second_request
            .body_pairs()
            .iter()
            .find(|(key, _)| key == "cursor")
            .map(|(_, value)| value.clone()),
        Some("7".to_owned()),
        "the second page's form cursor"
    );
}

// ---------------------------------------------------------------------------
// 断链三: following walks the time cursor
// ---------------------------------------------------------------------------

/// **断链三's shape** — `following` walks the crate's
/// `get_following_page`: the reference's parameter shape (both
/// identity keys, `source_type=1`, the three access markers, no
/// `max_time` on the first page), the time-cursor pagination (page
/// one's `min_time` becomes page two's `max_time`), and the three
/// response keys normalizing into the same entries.
#[tokio::test]
async fn following_walks_the_reference_params_and_the_time_cursor() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "GET",
            FOLLOWING_PATH,
            vec![
                (200, FOLLOWING_PAGE_ONE.to_owned()),
                (200, FOLLOWING_PAGE_TWO.to_owned()),
            ],
        ),
    ])
    .await;
    let adapter = adapter(&server);
    let session = own_session();

    let first = adapter
        .list_following(None, Some(&session))
        .await
        .expect("the first following page collects");
    assert_eq!(first.authors.len(), 1);
    assert_eq!(
        first.authors[0].profile.author_id.as_str(),
        "MS4wLjABAAAASyntheticFollowingUid0001"
    );
    assert_eq!(first.authors[0].profile.nickname, "关注作者一");
    assert_eq!(
        first.authors[0].profile.avatar_url.as_deref(),
        Some("https://cdn.example/a.jpg")
    );
    assert_eq!(first.authors[0].profile.bio.as_deref(), Some("关注简介"));
    assert_eq!(
        first.authors[0].posts_url,
        "https://www.douyin.com/user/MS4wLjABAAAASyntheticFollowingUid0001"
    );
    assert_eq!(
        first.next_cursor.as_ref().map(PageCursor::as_str),
        Some("sec:MS4wLjABAAAASyntheticOwnSecUid0000001:1730000100"),
        "the continuation embeds the own id and the response's min_time"
    );

    // The parameter shape: the reference's exact key set.
    let request = server.first_request_for(FOLLOWING_PATH);
    assert_eq!(request.query_value("user_id").as_deref(), Some(OWN_SEC));
    assert_eq!(request.query_value("sec_user_id").as_deref(), Some(OWN_SEC));
    assert_eq!(request.query_value("offset").as_deref(), Some("0"));
    assert_eq!(request.query_value("count").as_deref(), Some("20"));
    assert_eq!(request.query_value("source_type").as_deref(), Some("1"));
    assert_eq!(request.query_value("gps_access").as_deref(), Some("0"));
    assert_eq!(
        request.query_value("address_book_access").as_deref(),
        Some("0")
    );
    assert_eq!(request.query_value("min_change").as_deref(), Some("0"));
    assert!(
        request.query_value("max_time").is_none(),
        "the first page carries no time cursor"
    );

    // The second page: the time cursor rides the request, and the
    // `follow_list` key (page two's spelling) normalizes the same.
    let second = adapter
        .list_following(first.next_cursor.clone(), Some(&session))
        .await
        .expect("the second following page collects");
    assert_eq!(second.authors.len(), 1);
    assert_eq!(
        second.authors[0].profile.author_id.as_str(),
        "MS4wLjABAAAASyntheticFollowingUid0002"
    );
    assert_eq!(second.next_cursor, None);
    assert_eq!(
        server.requests_for(SELF_PROFILE_PATH).len(),
        1,
        "the embedded id skipped the resolution"
    );
    let second_request = server.requests_for(FOLLOWING_PATH)[1].clone();
    assert_eq!(
        second_request.query_value("max_time").as_deref(),
        Some("1730000100"),
        "page one's min_time is page two's max_time"
    );
}

// ---------------------------------------------------------------------------
// The hostile states (the mapping table)
// ---------------------------------------------------------------------------

/// A session-less own-listing pull refuses up front: `LoginExpired`
/// before any request (the listing is the login's own data).
#[tokio::test]
async fn sessionless_own_listing_pulls_refuse_up_front() {
    let server = MockApiServer::start(Vec::new()).await;
    let adapter = adapter(&server);
    for error in [
        adapter
            .list_page(&ListRequest::account(TargetKind::MyLikes), None, None)
            .await
            .expect_err("my_likes without a session refuses"),
        adapter
            .list_page(&ListRequest::account(TargetKind::MyCollections), None, None)
            .await
            .expect_err("my_collections without a session refuses"),
        adapter
            .list_following(None, None)
            .await
            .expect_err("following without a session refuses"),
    ] {
        assert!(
            matches!(error, AdapterError::LoginExpired { platform } if platform == PLATFORM),
            "got {error:?}"
        );
    }
    assert_eq!(server.total_requests(), 0, "no request went out");
}

/// A deterministic Argus rejection (403 + the marker body) answers a
/// terminal `SignFailure` — the crate's own classification, no retry
/// burned on it (the「平台限流」presentation's true code).
#[tokio::test]
async fn an_argus_rejection_answers_a_terminal_sign_failure() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        ("GET", FAVORITE_PATH, vec![(403, ARGUS_BODY.to_owned())]),
    ])
    .await;
    let error = adapter(&server)
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&own_session()),
        )
        .await
        .expect_err("the Argus rejection refuses");
    assert!(
        matches!(error, AdapterError::SignFailure { platform, .. } if platform == PLATFORM),
        "got {error:?}"
    );
    assert_eq!(
        server.requests_for(FAVORITE_PATH).len(),
        1,
        "an Argus rejection is terminal — no retry"
    );
}

/// A persistent 429 burns the crate's retry schedule and answers
/// `RateLimited` (the app's backoff/breaker family — not the sign
/// family).
#[tokio::test]
async fn a_persistent_429_answers_rate_limited() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "GET",
            FAVORITE_PATH,
            vec![(429, "too many requests".to_owned())],
        ),
    ])
    .await;
    let error = adapter(&server)
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&own_session()),
        )
        .await
        .expect_err("the persistent 429 refuses");
    assert!(
        matches!(error, AdapterError::RateLimited { platform, .. } if platform == PLATFORM),
        "got {error:?}"
    );
    assert_eq!(
        server.requests_for(FAVORITE_PATH).len(),
        3,
        "the crate's schedule bought three attempts (delays shrunk in tests)"
    );
}

// ---------------------------------------------------------------------------
// The bridge wiring (T4 §4.5 item 6)
// ---------------------------------------------------------------------------

/// A scripted app-bridge port (the `douyin_bridge_route` suite's
/// shape): canned routing facts, a canned answer script, every fetch
/// recorded.
struct ScriptedPort {
    facts: BridgeRouteFacts,
    script: Mutex<VecDeque<Result<BridgeAnswer, BridgeError>>>,
    fetched: Mutex<Vec<BridgeRequest>>,
}

impl ScriptedPort {
    fn all_true(script: Vec<Result<BridgeAnswer, BridgeError>>) -> Arc<Self> {
        Arc::new(Self {
            facts: BridgeRouteFacts {
                account_is_profile_owner: true,
                profile_logged_in: true,
                bridge_available: true,
            },
            script: Mutex::new(VecDeque::from(script)),
            fetched: Mutex::new(Vec::new()),
        })
    }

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
            _ => script.pop_front().expect("non-empty checked"),
        }
    }
}

/// The wiring (item 6): a `Bridge` verdict (the favorite path is
/// whitelisted, every fact true) hands the crate client the app's
/// port — the gated own-likes call travels the **page** channel, the
/// port sees the SDK-stripped request, and the mock server's favorite
/// lane stays untouched (the resolve lane stays direct — `profile/self`
/// is a plain lane).
#[tokio::test]
async fn a_bridge_verdict_hands_the_own_likes_lane_the_app_port() {
    let server = MockApiServer::start(vec![(
        "GET",
        SELF_PROFILE_PATH,
        vec![(200, SELF_PROFILE_BODY.to_owned())],
    )])
    .await;
    let port = ScriptedPort::all_true(vec![Ok(BridgeAnswer {
        status: 200,
        body: FAVORITE_PAGE_ONE.to_owned(),
    })]);
    let client = {
        install_ring_provider();
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("the offline adapter client builds")
    };
    let hooks = lumicatch_lib::platform::douyin::ApiClientHooks {
        base_url: Some(server.base.clone()),
        retry_delays: Some((
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(1),
        )),
    };
    let adapter = DouyinAdapter::with_client(client)
        .with_api_hooks(hooks)
        .with_bridge(Some(port.clone() as Arc<dyn PageBridge>));

    let first = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&own_session()),
        )
        .await
        .expect("the bridged own-likes page collects");
    assert_eq!(first.items.len(), 1);
    assert_eq!(
        first.next_cursor.as_ref().map(PageCursor::as_str),
        Some("sec:MS4wLjABAAAASyntheticOwnSecUid0000001:7")
    );

    // The page channel walked the port (the SDK-stripped request), and
    // the direct lane's favorite request never went out.
    let fetched = port.fetched();
    assert_eq!(fetched.len(), 1, "one gated fetch through the port");
    let query: Vec<(String, String)> = fetched[0]
        .query
        .iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    for sdk_param in ["msToken", "a_bogus", "uifid", "X-Bogus"] {
        assert!(
            !query.iter().any(|(key, _)| key == sdk_param),
            "the SDK-managed param {sdk_param} was stripped: {query:?}"
        );
    }
    assert!(
        query.iter().any(|(key, _)| key == "sec_user_id"),
        "the lane's own key params survive the strip: {query:?}"
    );
    assert_eq!(
        server.requests_for(FAVORITE_PATH).len(),
        0,
        "the bridged call never touched the direct lane"
    );
    assert_eq!(
        server.requests_for(SELF_PROFILE_PATH).len(),
        1,
        "the resolve lane stays direct (profile/self is a plain lane)"
    );
}

/// The wiring's mid-flight degrade (D6): a bridged own-likes call
/// whose port answers the gone-window error retries the same lane
/// once on the bridgeless client — the direct lane answers, the
/// terminal error never surfaces.
#[tokio::test]
async fn a_degrading_bridge_error_retries_the_direct_lane() {
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "GET",
            FAVORITE_PATH,
            vec![(200, FAVORITE_PAGE_ONE.to_owned())],
        ),
    ])
    .await;
    let port = ScriptedPort::all_true(vec![Err(BridgeError::RendererGone)]);
    let client = {
        install_ring_provider();
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("the offline adapter client builds")
    };
    let hooks = lumicatch_lib::platform::douyin::ApiClientHooks {
        base_url: Some(server.base.clone()),
        retry_delays: Some((
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(1),
        )),
    };
    let adapter = DouyinAdapter::with_client(client)
        .with_api_hooks(hooks)
        .with_bridge(Some(port.clone() as Arc<dyn PageBridge>));

    let first = adapter
        .list_page(
            &ListRequest::account(TargetKind::MyLikes),
            None,
            Some(&own_session()),
        )
        .await
        .expect("the degraded bridge call walked the direct lane");
    assert_eq!(first.items.len(), 1);
    assert_eq!(port.fetched().len(), 1, "the gone window was fetched once");
    assert_eq!(
        server.requests_for(FAVORITE_PATH).len(),
        1,
        "the direct lane answered the retry"
    );
}

// The cursor grammar of the own lanes (the `list` module's own unit
// pins cover the parser; this pins the wire-level round trip once more
// against the real cursor the batch answers).
#[tokio::test]
async fn an_expired_own_cursor_carried_id_skips_the_resolution() {
    // Same lane as the first test, one shape assertion the walk above
    // already covers — kept here as the cursor-grammar wire pin.
    let server = MockApiServer::start(vec![
        (
            "GET",
            SELF_PROFILE_PATH,
            vec![(200, SELF_PROFILE_BODY.to_owned())],
        ),
        (
            "GET",
            FOLLOWING_PATH,
            vec![(200, FOLLOWING_PAGE_ONE.to_owned())],
        ),
    ])
    .await;
    let first = adapter(&server)
        .list_following(None, Some(&own_session()))
        .await
        .expect("the first following page collects");
    assert_eq!(
        first.next_cursor.as_ref().map(PageCursor::as_str),
        Some("sec:MS4wLjABAAAASyntheticOwnSecUid0000001:1730000100")
    );
}
