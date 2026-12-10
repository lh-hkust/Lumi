//! Douyin paged listings (T 2.2, FR-DL-02/03/04; T 2.5's incremental
//! cursors; T 3.4's own-listing calibers): `list_page`'s real
//! implementation behind the adapter's [`PlatformAdapter`] entry point —
//! the three author listing calibers, the 合集/音乐页 variants, and the
//! `my_*` own listings.
//!
//! # Endpoints (the ASSUMPTION ledger)
//!
//! Every endpoint rides the web chain's exact request shape — the
//! a_bogus/X-Bogus signature, the Argus gate signature when a uifid
//! cookie exists, the reference client's headers — the same machinery
//! [`meta`] signs the detail endpoint with (`sign_web_query`, shared).
//!
//! | Listing | Endpoint | Notes |
//! |---|---|---|
//! | `author_posts` | `/aweme/v1/web/aweme/post/` | The reference's user-posts listing; `sec_user_id` + cursor. |
//! | `author_likes` | `/aweme/v1/web/aweme/favorite/` | ASSUMPTION: the web favorite endpoint answers another author's *public* likes list for `sec_user_id`; the M2 scope (FR-DL-03) depends on 对方公开. |
//! | `author_collections` | `/aweme/v1/web/aweme/collect/` | ASSUMPTION: no reference-backed public endpoint for another author's favorites; the collect family is the closest documented shape. Unverified until L5 — acceptance is mock-driven (the delivery workflow's rule). |
//! | 合集 variant | `/aweme/v1/web/mix/aweme/` | The mix listing (`mix_id` + cursor). |
//! | 音乐页 variant | `/aweme/v1/web/music/aweme/` | ASSUMPTION: the music page's works listing (`music_id` + cursor). |
//! | `my_likes` (T 3.4) | `/aweme/v1/web/aweme/favorite/` | ASSUMPTION: the same favorite endpoint keyed by the *account's own* sec_uid answers the logged-in user's likes; the own sec_uid is resolved per walk from the user-info route below. |
//! | `my_collections` (T 3.4) | `/aweme/v1/web/aweme/collect/` | ASSUMPTION: the collect family keyed by the own sec_uid answers the logged-in user's collections. The per-分组 caliber rides the entry payloads — each collected work's raw JSON retains its folder facts (the 登记来源 audit trail), matching the keyed-variant classification (task-model §2's 评审补充). |
//!
//! The `my_*` walk's own-sec_uid resolution (T 3.4, ASSUMPTION):
//! `/aweme/v1/web/im/user/info/` — the probe lane's own endpoint
//! (login-gated, the shared `is_login_required` classifier) — is asked
//! once per walk, unsigned (the probe's own request shape: the
//! WEB_HEADERS plus the session's cookie header), for the logged-in
//! user's `sec_uid`; the continuation cursor embeds it
//! (`sec:<id>:<max>`) so later pages skip the resolution. A `my_*`
//! request without a session is refused up front with `LoginExpired`:
//! the listing *is* the login's own data, there is no anonymous shape
//! to try.
//!
//! # Response translation (防腐层)
//!
//! `status_code == 0` + `aweme_list` → the page's works, each through
//! [`meta::normalize_detail`] (paid/DRM refusals degrade to an
//! identity-only stub — the listing page itself must never fail because
//! one of its works is paid; the item's own metadata fetch refuses it
//! properly, FR-DL-11); `has_more`/`max_cursor` → the continuation
//! cursor. Failures: 429 → [`AdapterError::RateLimited`] (with the
//! server's hint), transport → [`AdapterError::Network`], and every
//! other answered-but-unusable outcome (403/5xx, empty or non-JSON
//! body, `status_code != 0`) → [`AdapterError::SignFailure`] —
//! ERR-01's retryable bucket, the engine's wait-retry loop's fuel.
//! ASSUMPTION: unlike the detail chain, listings have **no App-API
//! fallback** in T 2.2 (the X-Gorgon listing chain is future work; a
//! dead web listing retries rather than fails over).
//!
//! The visibility signal (J2-E2 / FR-DL-03-A1): ASSUMPTION — a hidden
//! likes/collect listing answers `status_code != 0` with no
//! `aweme_list`, which this adapter reports as
//! [`AdapterError::TargetNotPublic`] for those kinds; the same shape on
//! the posts listing stays the generic `SignFailure` (a public posts
//! list cannot be hidden — it is the author's homepage itself). The
//! default `probe_visibility` (first page) rides this translation. The
//! `my_*` listings never report `TargetNotPublic` (a hidden own
//! listing is a login problem — `is_login_required` answers first —
//! not a visibility one).
//!
//! # Ordering caliber (口径)
//!
//! The endpoints answer their platform's own listing order — posts by
//! publish time descending, favorite/collect by behavior time
//! descending (the author *and* own listings alike: 点赞/收藏时间, the
//! `my_*` caliber's clock per task-model §2) — preserved verbatim into
//! the [`PageBatch`] (the contract's ordering note; the engine never
//! re-sorts).

use serde_json::Value;

use super::meta::{
    is_login_required, network_error, normalize_detail, sign_failure_str, web_send_soft_refresh,
    with_audit, WebRoute, WebSendAnswer, WebSendError, WebSendSpec, WebSession,
};
use super::sign::config::SignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorMeta, ListRequest, ListingVariant, PageBatch,
    PageCursor, WorkId, WorkMeta, WorkType,
};

/// The author-posts listing endpoint (reference `get_user_post_videos`).
const POST_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/post/";

/// ASSUMPTION (module doc): the web favorite endpoint answers another
/// author's public likes list.
const FAVORITE_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/favorite/";

/// ASSUMPTION (module doc): the collect family is the closest documented
/// shape for another author's public favorites listing.
const COLLECT_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/collect/";

/// The 合集 (mix) listing endpoint.
const MIX_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/mix/aweme/";

/// ASSUMPTION (module doc): the music page's works listing endpoint.
const MUSIC_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/music/aweme/";

/// The user-info route the `my_*` walks resolve the own sec_uid
/// through (module doc's ASSUMPTION ledger) — the probe lane's own
/// login-gated endpoint.
const USER_INFO_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/im/user/info/";

/// The page size every listing requests (the reference's count).
const PAGE_SIZE: i64 = 20;

/// Listing response body cap (the detail chain's budget — a page of 20
/// awemes is well under it).
const LIST_BODY_CAP: usize = 4 * 1024 * 1024;

/// Which listing the request walks, and the identity it keys on.
#[cfg_attr(test, derive(Debug))]
enum ListingRoute {
    /// The author's posts/likes/collections listing (`sec_user_id`).
    Author {
        /// The endpoint the caliber pages.
        endpoint: &'static str,
        /// The author's sec_uid.
        sec_uid: AuthorId,
        /// Whether a refused answer (status_code != 0, no list) reports
        /// `TargetNotPublic` — the hidden-list signal (module doc).
        hidden_means_not_public: bool,
    },
    /// A 合集/音乐页 variant listing (the page's own id).
    Variant {
        /// Which variant page (module doc's endpoint table).
        variant: ListingVariant,
        /// The page's id (mix/collection or music id).
        list_id: String,
    },
    /// The logged-in account's own listing (T 3.4, `my_likes` /
    /// `my_collections`): the endpoint pages the account's own
    /// likes/collections keyed by the account's own sec_uid — resolved
    /// once per walk (module doc), carried by the continuation cursor.
    My {
        /// The endpoint the caliber pages (favorite/collect).
        endpoint: &'static str,
    },
}

/// Collects one page of a douyin listing (module doc: endpoints,
/// translation, ordering). `cursor` is `None` for the first page;
/// `web_route` is the call's routing context (T U.18b's degrade switch —
/// named apart from the local [`ListingRoute`], the caliber this page
/// walks).
pub(crate) async fn list_page(
    client: &reqwest::Client,
    web_route: &WebRoute,
    target: &ListRequest,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<PageBatch, AdapterError> {
    let route = route_of(target)?;
    let config = SignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    let mut web = WebSession::from_session(session);

    // — the request: the shared web param table plus the listing's own
    //   key params, signed exactly like the detail chain —
    let max_cursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_else(|| "0".to_owned());
    // The `my_*` walk's own sec_uid: resolved on the first page (one
    // unsigned user-info round-trip, module doc), carried by the
    // continuation cursor afterwards — and the walk itself refuses
    // a session-less request up front (the listing is the login's own
    // data; there is no anonymous shape to try).
    let (endpoint, key_params, hidden_means_not_public) = match &route {
        ListingRoute::Author {
            endpoint,
            sec_uid,
            hidden_means_not_public,
        } => (
            *endpoint,
            vec![
                ("sec_user_id".to_owned(), sec_uid.as_str().to_owned()),
                ("max_cursor".to_owned(), max_cursor.clone()),
                ("count".to_owned(), PAGE_SIZE.to_string()),
            ],
            *hidden_means_not_public,
        ),
        ListingRoute::My { endpoint } => {
            let Some(_session) = session else {
                return Err(AdapterError::LoginExpired { platform: PLATFORM });
            };
            let carried = cursor.as_ref().and_then(|cursor| {
                cursor
                    .as_str()
                    .strip_prefix("sec:")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(sec, _)| sec.to_owned())
            });
            let sec_uid = match carried {
                Some(sec_uid) => sec_uid,
                None => {
                    // The walk's first page: resolve the own identity
                    // (module doc's ASSUMPTION shape).
                    let resolved = resolve_own_sec_uid(client, &web).await?;
                    resolved.as_str().to_owned()
                }
            };
            (
                *endpoint,
                vec![
                    ("sec_user_id".to_owned(), sec_uid),
                    ("max_cursor".to_owned(), max_cursor.clone()),
                    ("count".to_owned(), PAGE_SIZE.to_string()),
                ],
                false,
            )
        }
        ListingRoute::Variant { variant, list_id } => {
            let (endpoint, key) = match variant {
                ListingVariant::Collection => (MIX_ENDPOINT, "mix_id"),
                ListingVariant::MusicPage => (MUSIC_ENDPOINT, "music_id"),
            };
            (
                endpoint,
                vec![
                    (key.to_owned(), list_id.clone()),
                    ("cursor".to_owned(), max_cursor.clone()),
                    ("count".to_owned(), PAGE_SIZE.to_string()),
                ],
                false,
            )
        }
    };
    let mut params: Vec<(String, String)> = web_param_table()
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    // The `sec_user_id` this page keys on (the `my_*` continuation's
    // embedded id), read back before the params join the request.
    let keyed_sec_uid = data_keyed_sec_uid(&key_params);
    params.extend(key_params);

    // — the send (ACC-03's soft refresh rides inside: an empty-200
    //   anti-bot marker silently refreshes the msToken and retries the
    //   same page once) —
    let answer = web_send_soft_refresh(
        client,
        &mut web,
        web_route,
        // The listing face: the shared web param table plus this
        // caliber's key params — session-free, so the builder ignores
        // the session (the soft refresh re-signs the same pairs).
        |_web| {
            WebSendSpec::get(
                endpoint,
                params
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            )
        },
        &config,
        LIST_BODY_CAP,
    )
    .await
    .map_err(|error| match error {
        // The direct chain's own sign failure (the unchanged pre-seam
        // message).
        WebSendError::Sign(error) => sign_failure_str(&format!("the listing sign failed: {error}")),
        // The bridge lane's terminal answer — already classified
        // (P10/P11/P12); it surfaces as-is.
        WebSendError::Bridge(error) => error,
    })?;
    let data: Value = match answer {
        WebSendAnswer::Status {
            status: 429,
            retry_after,
        } => {
            return Err(AdapterError::RateLimited {
                platform: PLATFORM,
                retry_after,
            });
        }
        WebSendAnswer::Status { status, .. } => {
            // ASSUMPTION (module doc): no App fallback for listings — the
            // retryable sign family (ERR-01) carries 403/5xx.
            return Err(sign_failure_str(&format!(
                "the listing endpoint answered {status}"
            )));
        }
        WebSendAnswer::Transport => {
            return Err(network_error("the listing transport failed"));
        }
        WebSendAnswer::Unreadable => {
            return Err(sign_failure_str("the listing body was unreadable"));
        }
        WebSendAnswer::EmptyBody => {
            // The anti-bot marker persisted past ACC-03's refresh retry —
            // the original non-answer classification (ERR-01).
            return Err(sign_failure_str(
                "the listing kept answering an empty body after the msToken refresh",
            ));
        }
        WebSendAnswer::Body(body) => match serde_json::from_slice::<Value>(&body) {
            Ok(data) if data.is_object() => data,
            _ => return Err(sign_failure_str("the listing answered non-JSON")),
        },
    };

    if is_login_required(&data) {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }

    // The visibility signal (module doc): a refused likes/collect
    // listing reports TargetNotPublic.
    let status_code = data["status_code"].as_i64().unwrap_or(0);
    if status_code != 0 {
        if hidden_means_not_public && !data["aweme_list"].is_array() {
            return Err(AdapterError::TargetNotPublic {
                platform: PLATFORM,
                kind: target.kind,
            });
        }
        return Err(sign_failure_str(&format!(
            "the listing answered status_code {status_code}"
        )));
    }

    let items = data["aweme_list"]
        .as_array()
        .map(|awemes| awemes.iter().map(listing_work).collect())
        .unwrap_or_default();
    let has_more =
        data["has_more"].as_i64().unwrap_or(0) != 0 || data["has_more"].as_bool().unwrap_or(false);
    let next_cursor = has_more.then(|| {
        let max = data["max_cursor"].as_i64().unwrap_or(0).to_string();
        match route {
            // The `my_*` continuation embeds the walk's own sec_uid
            // (module doc): the next page skips the resolution. The
            // id is the one this page used — resolved here or carried
            // by the incoming cursor.
            ListingRoute::My { .. } => PageCursor::new(format!("sec:{keyed_sec_uid}:{max}")),
            _ => PageCursor::new(max),
        }
    });
    Ok(PageBatch { items, next_cursor })
}

/// The `sec_user_id` parameter value one request carried (the `my_*`
/// continuation's embedded id): the params are already built, so the
/// lookup reads the pair back instead of threading another local.
fn data_keyed_sec_uid(key_params: &[(String, String)]) -> String {
    key_params
        .iter()
        .find(|(name, _)| name == "sec_user_id")
        .map(|(_, value)| value.clone())
        .unwrap_or_default()
}

/// Resolves the logged-in account's own sec_uid (module doc's
/// ASSUMPTION): one unsigned user-info round-trip carrying the
/// session's cookie header — the probe lane's own request shape. The
/// login-required rule is shared (`is_login_required`, single source);
/// a body without the sec_uid is the retryable sign family (an
/// endpoint-shape drift, never a login verdict).
///
/// T 3.5 shares this resolver with the following listing (its
/// `following.rs` module): both walks key their first page on the
/// account's own identity and carry it inside their continuation
/// cursors afterwards — one resolution rule, one request shape.
pub(super) async fn resolve_own_sec_uid(
    client: &reqwest::Client,
    web: &WebSession,
) -> Result<AuthorId, AdapterError> {
    let mut request = client.get(USER_INFO_ENDPOINT);
    for (name, value) in super::meta::WEB_HEADERS {
        request = request.header(name, value);
    }
    if let Some(header) = &web.cookie_header {
        // The sanctioned value egress (the probe's own discipline): on
        // the request, never a log line.
        request = request.header("Cookie", header);
    }
    let response = request
        .send()
        .await
        .map_err(|error| network_error(&format!("the own-identity resolution failed: {error}")))?;
    if response.status().as_u16() != 200 {
        return Err(sign_failure_str(&format!(
            "the own-identity resolution answered {}",
            response.status().as_u16()
        )));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|_| sign_failure_str("the own-identity answer was not JSON"))?;
    if is_login_required(&body) {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }
    let sec_uid = body["data"]["user"]["sec_uid"]
        .as_str()
        .or_else(|| body["data"]["sec_uid"].as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            sign_failure_str("the own-identity answer carried no sec_uid (endpoint drift?)")
        })?;
    Ok(AuthorId::new(sec_uid))
}

/// The route one listing request walks (module doc's endpoint table).
fn route_of(target: &ListRequest) -> Result<ListingRoute, AdapterError> {
    if let Some(listing) = &target.variant {
        return Ok(ListingRoute::Variant {
            variant: listing.variant,
            list_id: listing.list_id.as_str().to_owned(),
        });
    }
    // The `my_*` kinds carry no author id by construction
    // (`ListRequest::account`); route them before the author check.
    if matches!(
        target.kind,
        crate::platform::contract::TargetKind::MyLikes
            | crate::platform::contract::TargetKind::MyCollections
    ) {
        let endpoint = match target.kind {
            crate::platform::contract::TargetKind::MyLikes => FAVORITE_ENDPOINT,
            _ => COLLECT_ENDPOINT,
        };
        return Ok(ListingRoute::My { endpoint });
    }
    let Some(sec_uid) = target.author_id.as_ref() else {
        // `following_selection` is T 3.5's lane; anything else
        // account-shaped that reached here is the same refusal.
        return Err(AdapterError::UnsupportedLink {
            url: target.kind.code().to_owned(),
        });
    };
    match target.kind {
        crate::platform::contract::TargetKind::AuthorPosts => Ok(ListingRoute::Author {
            endpoint: POST_ENDPOINT,
            sec_uid: sec_uid.clone(),
            hidden_means_not_public: false,
        }),
        crate::platform::contract::TargetKind::AuthorLikes => Ok(ListingRoute::Author {
            endpoint: FAVORITE_ENDPOINT,
            sec_uid: sec_uid.clone(),
            hidden_means_not_public: true,
        }),
        crate::platform::contract::TargetKind::AuthorCollections => Ok(ListingRoute::Author {
            endpoint: COLLECT_ENDPOINT,
            sec_uid: sec_uid.clone(),
            hidden_means_not_public: true,
        }),
        other => Err(AdapterError::UnsupportedLink {
            url: other.code().to_owned(),
        }),
    }
}

/// One listing entry → the standard [`WorkMeta`]: the full normalization
/// when the aweme is collectable, an identity-only stub when it is paid
/// or DRM-restricted (module doc — the item's own fetch refuses it, so
/// the refusal lands on the item, never on the page). The audit payload
/// is the entry's own JSON (the mock contract's documented listing
/// granularity).
fn listing_work(aweme: &Value) -> WorkMeta {
    let work_id = WorkId::new(
        aweme["aweme_id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or_default(),
    );
    match normalize_detail(aweme, &work_id) {
        Ok(meta) => with_audit(meta, &aweme.to_string()),
        Err(error) => {
            // Paid/DRM entries (and any other per-entry normalization
            // fault) cannot fail the page: the identity stub keeps the
            // walk alive, and the item's own fetch surfaces the refusal
            // (FR-DL-11 lands on the item, never on the page).
            tracing::debug!(
                work_id = %work_id,
                code = error.code(),
                "a listing entry refused to normalize; the item's own fetch owns the refusal"
            );
            let author = &aweme["author"];
            WorkMeta {
                platform: PLATFORM,
                work_id,
                work_type: WorkType::Video,
                author: AuthorMeta {
                    author_id: crate::platform::contract::AuthorId::new(
                        author["sec_uid"].as_str().unwrap_or_default(),
                    ),
                    nickname: author["nickname"].as_str().unwrap_or("unknown").to_owned(),
                    avatar_url: None,
                    bio: author["signature"]
                        .as_str()
                        .map(str::trim)
                        .filter(|bio| !bio.is_empty())
                        .map(str::to_owned),
                },
                title: None,
                description: None,
                cover_url: None,
                published_at: aweme["create_time"].as_i64(),
                media: Vec::new(),
                raw_json: None,
            }
        }
    }
}

/// The web param table every listing shares (the detail chain's table
/// minus `aweme_id`, plus the browser fingerprint block the reference's
/// listing clients send). The following walk (T 3.5's `following.rs`)
/// shares it too — one request shape across every signed web listing.
pub(super) fn web_param_table() -> Vec<(&'static str, &'static str)> {
    vec![
        ("device_platform", "webapp"),
        ("aid", "6383"),
        ("channel", "channel_pc_web"),
        ("update_version_code", "170400"),
        ("pc_client_type", "1"),
        ("pc_libra_divert", "Windows"),
        ("version_code", "290100"),
        ("version_name", "29.1.0"),
        ("cookie_enabled", "true"),
        ("screen_width", "1536"),
        ("screen_height", "864"),
        ("browser_language", "zh-CN"),
        ("browser_platform", "Win32"),
        ("browser_name", "Chrome"),
        ("browser_version", "139.0.0.0"),
        ("browser_online", "true"),
        ("engine_name", "Blink"),
        ("engine_version", "139.0.0.0"),
        ("os_name", "Windows"),
        ("os_version", "10"),
        ("cpu_core_num", "16"),
        ("device_memory", "8"),
        ("platform", "PC"),
        ("downlink", "10"),
        ("effective_type", "4g"),
        ("round_trip_time", "200"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::contract::TargetKind;

    /// The `my_*` kinds route to the own-listing endpoints (module
    /// doc's table): own likes on the favorite family, own collections
    /// on the collect family — the T 3.4 caliber routing.
    #[test]
    fn my_kinds_route_to_the_own_listings() {
        let likes = ListRequest::account(TargetKind::MyLikes);
        let collects = ListRequest::account(TargetKind::MyCollections);
        match route_of(&likes).expect("route") {
            ListingRoute::My { endpoint } => assert_eq!(endpoint, FAVORITE_ENDPOINT),
            other => panic!("my_likes must route My, got {other:?}"),
        }
        match route_of(&collects).expect("route") {
            ListingRoute::My { endpoint } => assert_eq!(endpoint, COLLECT_ENDPOINT),
            other => panic!("my_collections must route My, got {other:?}"),
        }
    }

    /// The account kinds with no `list_page` route still refuse —
    /// `following_selection` has its own lane since T 3.5 (the
    /// `following.rs` module's `list_following`, never this
    /// works-listing surface), so reaching it here stays the same
    /// refusal: the works pipeline never walks a selection kind.
    #[test]
    fn unimplemented_account_kind_refuses() {
        let request = ListRequest::account(TargetKind::FollowingSelection);
        assert!(matches!(
            route_of(&request),
            Err(AdapterError::UnsupportedLink { .. })
        ));
    }

    /// The `my_*` continuation cursor's grammar: `sec:<id>:<max>` is
    /// one opaque token the same adapter parses back — the embedded id
    /// survives the round shape (the next page's key).
    #[test]
    fn my_cursor_embeds_the_own_sec_uid() {
        let params = vec![
            ("sec_user_id".to_owned(), "MS4wLjABOWN".to_owned()),
            ("max_cursor".to_owned(), "40".to_owned()),
        ];
        assert_eq!(data_keyed_sec_uid(&params), "MS4wLjABOWN");
        assert_eq!(data_keyed_sec_uid(&[]), "");
    }
}
