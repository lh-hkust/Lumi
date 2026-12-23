//! Douyin paged listings (T 2.2, FR-DL-02/03/04; T 2.5's incremental
//! cursors; T 3.4's own-listing calibers; T 4.0's crate-lane repair):
//! `list_page`'s real implementation behind the adapter's
//! [`PlatformAdapter`] entry point — the three author listing calibers,
//! the 合集/音乐页 variants, and the `my_*` own listings.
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
//! | `my_likes` (T 4.0) | `/aweme/v1/web/aweme/favorite/` | Reference-backed (the T 4.0 crate lane): the `douyin-api` crate's `get_user_like`, keyed by the account's own sec_uid. |
//! | `my_collections` (T 4.0) | `POST /aweme/v1/web/aweme/listcollection/` | Reference-backed (the T 4.0 crate lane): the crate's `get_user_collection` — a form-encoded POST whose `count`/`cursor` live in the request body (the reference's `get_user_collection`). The per-分组 caliber rides the entry payloads — each collected work's raw JSON retains its folder facts (the 登记来源 audit trail). |
//!
//! # The `my_*` crate lane (T 4.0 — the own-listing repair)
//!
//! The own-listing calibers walk the `douyin-api` crate's client (the
//! reference's endpoint/parameter chain, ported 1:1): the parameter
//! table is the crate's `default_query` — 30 items including
//! `support_h265`/`support_dash`/`uifid`/`msToken`, the table the
//! app-side lane below never carried — the request is signed and
//! retried by the crate's own channel (a_bogus/X-Bogus, the Argus
//! websign when a uifid cookie exists, the 1/2/5 s retry schedule),
//! and the call routes through [`api`]'s factory: the app's D1–D5
//! matrix decides whether the client gets the page-bridge at all, and
//! the crate-error → `AdapterError` mapping table lives in [`api`]'s
//! module doc (断链二's fix is the crate lane's POST shape;
//! 断链一's fix is `resolve_own_sec_uid` below).
//!
//! The `my_*` walk's own-sec_uid resolution (T 4.0,
//! reference-backed): `profile/self` (`/aweme/v1/web/user/profile/self/`)
//! — the crate's `get_self_info`, signed with the same default query —
//! is asked once per walk for the logged-in user's `user.sec_uid`; the
//! continuation cursor embeds it (`sec:<id>:<max>`) so later pages skip
//! the resolution. A `my_*` request without a session is refused up
//! front with `LoginExpired`: the listing *is* the login's own data,
//! there is no anonymous shape to try.
//!
//! # The parameter-table boundary (T 4.0, item 4 of the fix list)
//!
//! The crate lane (`my_*` + the following walk in [`following`]) walks
//! the crate's 30-item `default_query`; the app-side
//! [`web_param_table`] below (26 items — no
//! `support_h265`/`support_dash`/`uifid`/`msToken`) remains the table
//! of the **author/variant lanes** (author posts/likes/collections and
//! the 合集/音乐页 variants — chains outside this defect's scope;
//! their migration onto the crate's `get_user_post`/`get_user_mix`/
//! `get_mix_aweme`/`get_music_aweme` is follow-up work, tracked with
//! the endpoint table's ASSUMPTION rows above). The detail chain's
//! table is neither: [`meta`]'s `detail_send_spec` builds its own.
//! `web_param_table` is therefore **not retired** — its remaining
//! users are exactly the author/variant listing lanes.
//! The `im/user/info` route's own residual is registered the same
//! way: the account-side probe and nickname lanes (`account::probe`,
//! `account::profile`) still walk that route with the probe caliber —
//! their migration onto the crate's `profile/self` lane (one route,
//! one caliber, signed) is follow-up work; the listing walks' first
//! step is migrated (the design baseline §4.5 item 1's floor).
//!
//! # Response translation (防腐层)
//!
//! The `my_*` crate lane's translation: the crate's normalized page →
//! the page's works (each entry through [`meta::normalize_detail`],
//! the same per-entry tolerance as below) and the embedded cursor;
//! the crate-error → `AdapterError` mapping (LoginExpired /
//! RateLimited / SignFailure) is [`api`]'s table, and the deterministic
//! Argus rejection rides the page's own `failure` classification.
//! `my_*` listings never report `TargetNotPublic` (a refused own
//! listing is a login or sign problem — the crate's own classifiers
//! answer first), so the crate lane's translation below takes no
//! visibility arm.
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

use super::api::{map_api_client_error, ApiClientFactory, PagedLane};
use super::meta::{
    is_login_required, network_error, normalize_detail, sign_failure_str, web_send_soft_refresh,
    with_audit, WebRoute, WebSendAnswer, WebSendError, WebSendSpec, WebSession,
};
use super::sign::config::SignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorMeta, ListRequest, ListingVariant, PageBatch,
    PageCursor, TargetKind, WorkId, WorkMeta, WorkType,
};

/// The author-posts listing endpoint (reference `get_user_post_videos`).
const POST_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/post/";

/// ASSUMPTION (module doc): the web favorite endpoint answers another
/// author's public likes list.
const FAVORITE_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/favorite/";

/// ASSUMPTION (module doc): the collect family is the closest documented
/// shape for another author's public favorites listing.
const COLLECT_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/collect/";

/// The own-collections crate lane's endpoint (reference
/// `get_user_collection`): a form-encoded POST whose `count`/`cursor`
/// live in the request body (断链二's fix — the collect-family GET is
/// retired for the own caliber).
const LISTCOLLECTION_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/listcollection/";

/// The 合集 (mix) listing endpoint.
const MIX_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/mix/aweme/";

/// ASSUMPTION (module doc): the music page's works listing endpoint.
const MUSIC_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/music/aweme/";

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
    /// The logged-in account's own listing (T 4.0, `my_likes` /
    /// `my_collections`): the crate lane pages the account's own
    /// likes/collections — the kind names the crate method
    /// (`get_user_like` / `get_user_collection`), the own sec_uid is
    /// resolved once per walk (module doc), carried by the continuation
    /// cursor.
    My {
        /// Which own listing (MyLikes walks `get_user_like`,
        /// MyCollections walks `get_user_collection`).
        kind: TargetKind,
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
    api_hooks: &super::api::ApiClientHooks,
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
    let (endpoint, key_params, hidden_means_not_public) = match &route {
        ListingRoute::My { kind } => {
            // The own-listing caliber (T 4.0): the crate lane — resolved,
            // called, translated, and returned before the author/variant
            // face below (their web-param table and send seam stay
            // theirs). The already-loaded config rides along (one load
            // per page call, never one per lane).
            return own_listing_page(&config, web_route, api_hooks, *kind, cursor, session).await;
        }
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
    // The author/variant continuation: the plain cursor (the `my_*`
    // continuation's embedded `sec:<id>:<max>` grammar belongs to the
    // crate lane's own translation below).
    let next_cursor = has_more.then(|| {
        let max = data["max_cursor"].as_i64().unwrap_or(0).to_string();
        PageCursor::new(max)
    });
    Ok(PageBatch { items, next_cursor })
}

/// Resolves the logged-in account's own sec_uid (module doc, T 4.0 —
/// reference-backed): the crate's `get_self_info` — the
/// `/aweme/v1/web/user/profile/self/` endpoint, a plain lane outside
/// the 14-path bridge whitelist, signed with the reference's full
/// default query (断链一's fix; the `im/user/info` probe lane and its
/// unsigned request are retired for the listing walks). The crate's own
/// classifiers carry the login verdict (a 2483/login-marked answer is
/// `LoginRequiredError`); an answer without the `user.sec_uid` is the
/// retryable sign family (an endpoint-shape drift, never a login
/// verdict).
///
/// T 3.5 shares this resolver with the following listing (its
/// `following.rs` module): both walks key their first page on the
/// account's own identity and carry it inside their continuation
/// cursors afterwards — one resolution rule, one request shape.
pub(super) async fn resolve_own_sec_uid(
    factory: &ApiClientFactory<'_>,
) -> Result<AuthorId, AdapterError> {
    // `profile/self` is a plain lane (never in the 14-path whitelist),
    // so the client stays bridgeless: the crate's direct signed channel
    // answers.
    let client = factory.client_for(false)?;
    match client.get_self_info().await {
        Ok(Some(user)) => {
            let sec_uid = user["sec_uid"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    sign_failure_str("the own-identity answer carried no sec_uid (endpoint drift?)")
                })?;
            Ok(AuthorId::new(sec_uid))
        }
        Ok(None) => Err(match client.last_risk_control_status() {
            // The module doc's 429 arm: the resolution burned the crate's
            // retry schedule on a risk-control answer — the same family
            // the pre-fix web lane surfaced as RateLimited.
            Some(429) => AdapterError::RateLimited {
                platform: PLATFORM,
                retry_after: None,
            },
            _ => sign_failure_str("the own-identity answer carried no user object"),
        }),
        Err(error) => Err(map_api_client_error(error)),
    }
}

/// Parses a `my_*` continuation cursor (`sec:<id>:<max>`, the module
/// doc's grammar): the embedded own sec_uid (the next page's key,
/// skipping the resolution) and the page cursor the next request
/// carries. An empty or foreign-shaped token degrades to the first
/// page (`(None, 0)`) — a malformed continuation restarts the walk
/// rather than failing it (the same tolerance the following lane's
/// own parser takes).
fn parse_own_cursor(raw: &str) -> (Option<String>, i64) {
    raw.strip_prefix("sec:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(sec, max)| {
            (
                (!sec.is_empty()).then(|| sec.to_owned()),
                max.parse::<i64>().unwrap_or(0),
            )
        })
        .unwrap_or((None, 0))
}

/// One own-listing page over the crate lane (module doc's T 4.0
/// section): resolve or carry the own sec_uid, drive the lane's crate
/// method under the app's routing matrix ([`api`]'s factory), and
/// translate the normalized page — the entries through the same
/// per-entry [`listing_work`] tolerance the author/variant lanes take,
/// the continuation cursor embedding the walk's own sec_uid.
async fn own_listing_page(
    config: &SignConfig,
    web_route: &WebRoute,
    api_hooks: &super::api::ApiClientHooks,
    kind: TargetKind,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<PageBatch, AdapterError> {
    // The listing is the login's own data: no session, no anonymous
    // shape (the module doc's own rule, unchanged).
    let Some(session) = session else {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    };
    let cookie_header = session.as_cookie_header();
    let factory = ApiClientFactory::new(config, Some(cookie_header), web_route, api_hooks);

    // The cursor's grammar: `sec:<id>:<max>` — the id embedded at the
    // walk's start, the page cursor the crate method receives.
    let raw_cursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_default();
    let (carried, max_cursor) = parse_own_cursor(&raw_cursor);
    let sec_uid = match carried {
        Some(sec_uid) => sec_uid,
        None => {
            // The walk's first page: resolve the own identity (the
            // crate's `get_self_info` lane). A deliberate trade-off:
            // MyCollections' own first page resolves the identity too
            // — the crate's `get_user_collection` is self-keyed and
            // needs no sec_uid, but the continuation cursor's grammar
            // is uniform across both own lanes (`sec:<id>:<max>`, the
            // one parser), so the resolution round-trip is spent once
            // per walk for the embedding alone. Merging the
            // collections lane onto the crate's self semantics (a
            // cursor without the embedded id) to save the round-trip
            // is follow-up work, registered with the module doc's
            // other follow-ups.
            let resolved = resolve_own_sec_uid(&factory).await?;
            resolved.as_str().to_owned()
        }
    };

    // The lane's own endpoint drives the routing verdict and the crate
    // method (the kind's caliber — favorite vs the form-POST lane).
    let (endpoint, lane) = match kind {
        TargetKind::MyLikes => (
            FAVORITE_ENDPOINT,
            PagedLane::Likes {
                sec_uid: sec_uid.as_str(),
            },
        ),
        TargetKind::MyCollections => (LISTCOLLECTION_ENDPOINT, PagedLane::Collection),
        // `route_of` refuses every other kind before this lane.
        other => {
            return Err(AdapterError::UnsupportedLink {
                url: other.code().to_owned(),
            })
        }
    };
    let (page, risk_status) = factory.call_paged(endpoint, lane, max_cursor).await?;

    // — the translation (module doc's 防腐层): the deterministic Argus
    //   rejection first, then the failed-request family with its 429
    //   arm, then the entries and the embedded continuation —
    if let Some(failure) = &page.failure {
        return Err(sign_failure_str(&format!(
            "the own listing was rejected (HTTP {}): {}",
            failure.status, failure.detail
        )));
    }
    if page.items_missing {
        // A present-but-null list key: a failed own listing, never an
        // empty one (the crate's own `items_missing` distinction).
        return Err(sign_failure_str(
            "the own listing answered a null list (a failed page, never an empty one)",
        ));
    }
    if douyin_api::client::page_request_failed(&page) {
        return Err(match risk_status {
            Some(429) => AdapterError::RateLimited {
                platform: PLATFORM,
                retry_after: None,
            },
            _ => sign_failure_str(
                "the own listing request failed (an empty answer or a non-zero status_code)",
            ),
        });
    }
    let items = page.items.iter().map(listing_work).collect();
    let next_cursor = page.has_more.then(|| {
        // The continuation embeds the walk's own sec_uid: the next page
        // skips the resolution (the id this page used — resolved here
        // or carried by the incoming cursor).
        PageCursor::new(format!("sec:{sec_uid}:{}", page.max_cursor))
    });
    Ok(PageBatch { items, next_cursor })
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
        return Ok(ListingRoute::My { kind: target.kind });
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
    /// doc's table): the kind names the crate lane's method — own
    /// likes on the favorite family (`get_user_like`), own
    /// collections on the form-POST lane (`get_user_collection`) —
    /// the T 4.0 crate-lane routing.
    #[test]
    fn my_kinds_route_to_the_own_listings() {
        let likes = ListRequest::account(TargetKind::MyLikes);
        let collects = ListRequest::account(TargetKind::MyCollections);
        match route_of(&likes).expect("route") {
            ListingRoute::My { kind } => assert_eq!(kind, TargetKind::MyLikes),
            other => panic!("my_likes must route My, got {other:?}"),
        }
        match route_of(&collects).expect("route") {
            ListingRoute::My { kind } => assert_eq!(kind, TargetKind::MyCollections),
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
    /// and the page cursor both survive the round shape (the next
    /// page's key and its `max_cursor`), and a foreign token degrades
    /// to the first page rather than failing the walk.
    #[test]
    fn my_cursor_round_trips_the_own_sec_uid_and_page_cursor() {
        assert_eq!(
            parse_own_cursor("sec:MS4wLjABOWN:40"),
            (Some("MS4wLjABOWN".to_owned()), 40)
        );
        // The first page: empty or foreign-shaped.
        assert_eq!(parse_own_cursor(""), (None, 0));
        assert_eq!(parse_own_cursor("40"), (None, 0));
        assert_eq!(parse_own_cursor("sec:only-id"), (None, 0));
        // A malformed page cursor degrades to the first page, keeping
        // the id.
        assert_eq!(
            parse_own_cursor("sec:MS4wLjABOWN:not-a-number"),
            (Some("MS4wLjABOWN".to_owned()), 0)
        );
    }
}
