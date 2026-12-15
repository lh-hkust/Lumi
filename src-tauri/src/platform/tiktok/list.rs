//! TikTok paged listings (T 5.1, FR-DL-02): `list_page`'s real
//! implementation behind the adapter's [`PlatformAdapter`] entry point —
//! the author-posts caliber over the web item-list endpoint.
//!
//! # Endpoints (the ASSUMPTION ledger)
//!
//! Every request rides the same signed web chain [`super::meta`]
//! documents (X-Bogus over the query, the msToken parameter, the shared
//! headers, the ACC-03-family empty-200 soft refresh):
//!
//! | Listing | Endpoint | Notes |
//! |---|---|---|
//! | `author_posts` | `/api/post/item_list/` | ASSUMPTION: the web posts listing keyed by `secUid` + `cursor`. |
//! | handle→secUid resolution | `/api/user/detail/` | ASSUMPTION: `uniqueId`-keyed user detail answering `userInfo.user` (the profile plus `secUid`). Run once per walk; the continuation cursor carries the resolved id. |
//!
//! Only the `author_posts` caliber is declared (the module docs of
//! [`super`] — the capability declaration stays honest), so every other
//! kind refuses up front with [`AdapterError::UnsupportedLink`]:
//! TikTok's like lists are private by default with no verified public
//! endpoint family, and the own/following listings have no verified web
//! endpoint in M5 — each stays `false` in the declaration until a real
//! sampling (L5 smoke) verifies its lane, never a speculative one.
//!
//! # Response translation (防腐层)
//!
//! `statusCode == 0` + `itemList` → the page's works, each through
//! [`super::meta::normalize_item_struct`] (paid/DRM entries degrade to an
//! identity-only stub — the listing page itself must never fail because
//! one of its works is paid; the item's own metadata fetch refuses it
//! properly, FR-DL-11); `hasMore` + `cursor` → the continuation token.
//! Failures follow the detail chain's table: 429 →
//! [`AdapterError::RateLimited`] (with the server's hint), transport →
//! [`AdapterError::Network`], login markers →
//! [`AdapterError::LoginExpired`], and every other answered-but-unusable
//! outcome → [`AdapterError::SignFailure`] (ERR-01, retryable — no App
//! fallback in M5, the module doc of [`super::meta`]).
//!
//! # The visibility signal (J2-E2)
//!
//! ASSUMPTION: a private account answers the resolution with
//! `userInfo.user.privateAccount == true` (or `secret == true`), which
//! this adapter reports as [`AdapterError::TargetNotPublic`] for the
//! `author_posts` kind — the J2 creation path greys its mode tab on
//! exactly this answer. An unknown handle answers the item-unavailable
//! code family and reports [`AdapterError::TargetNotFound`] (the handle
//! rides the work_id slot — the closest "named thing not found" shape,
//! the probe path maps it to "no profile"). The trait's default
//! `probe_visibility` (first page) rides this translation.
//!
//! # The cursor grammar
//!
//! The URL carries the @handle (the URL's identity), the listing keys on
//! the platform-side `secUid` — so the first page resolves the handle
//! once and the continuation cursor embeds the resolved id
//! (`sec:<secUid>:<cursor>`, the douyin `my_*` walks' grammar): later
//! pages skip the resolution round-trip. The cursor stays opaque to
//! every context except this adapter.
//!
//! # Ordering caliber (口径)
//!
//! The endpoint answers the platform's own listing order — posts by
//! publish time descending — preserved verbatim into the [`PageBatch`]
//! (the contract's ordering note; the engine never re-sorts).

use serde_json::Value;

use super::meta::{
    is_login_required, network_error, normalize_item_struct, sign_failure_str, web_param_table,
    web_send_soft_refresh, with_audit, WebSendAnswer, WebSendSpec, WebSession,
    ITEM_UNAVAILABLE_CODE,
};
use super::sign::TiktokSignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorMeta, ListRequest, PageBatch, PageCursor,
    TargetKind, WorkId, WorkMeta, WorkType,
};

/// ASSUMPTION (module doc): the web posts listing endpoint.
const POST_LIST_ENDPOINT: &str = "https://www.tiktok.com/api/post/item_list/";

/// ASSUMPTION (module doc): the `uniqueId`-keyed user detail endpoint the
/// handle→secUid resolution rides.
const USER_DETAIL_ENDPOINT: &str = "https://www.tiktok.com/api/user/detail/";

/// The page size every listing requests (the bytedance web family's
/// item-list count; ASSUMPTION).
const PAGE_SIZE: i64 = 35;

/// Listing/response body read caps (the detail chain's budget).
const LIST_BODY_CAP: usize = 4 * 1024 * 1024;

/// Collects one page of a TikTok listing (module doc: the route, the
/// resolution, the translation, the cursor grammar).
pub(crate) async fn list_page(
    client: &reqwest::Client,
    target: &ListRequest,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<PageBatch, AdapterError> {
    // The route: only the declared `author_posts` caliber has a lane
    // (module doc — the capability declaration's honest half; a caller
    // handing any other kind over gets the same refusal the UI's trimmed
    // options already imply).
    if target.kind != TargetKind::AuthorPosts
        || target.variant.is_some()
        || target.author_id.is_none()
    {
        return Err(AdapterError::UnsupportedLink {
            url: target.kind.code().to_owned(),
        });
    }
    let handle = target
        .author_id
        .as_ref()
        .expect("the route check guarantees the author id")
        .as_str()
        .to_owned();

    let config = TiktokSignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    let mut web = WebSession::from_session(session);

    // — the resolution: handle → secUid once per walk; the continuation
    //   cursor carries the resolved id so later pages skip it —
    let (sec_uid, page_cursor) = match cursor.as_ref().and_then(split_embedded_cursor) {
        Some((sec_uid, page_cursor)) => (sec_uid, page_cursor),
        None => {
            let resolved = resolve_sec_uid(client, &mut web, &handle, &config).await?;
            (resolved.as_str().to_owned(), "0".to_owned())
        }
    };

    // — the page request: the shared web table plus the listing's key
    //   params, signed like the detail chain —
    let answer = web_send_soft_refresh(
        client,
        &mut web,
        |web| list_spec(&sec_uid, &page_cursor, web, &config),
        LIST_BODY_CAP,
    )
    .await
    .map_err(|error| sign_failure_str(&format!("the listing sign failed: {error}")))?;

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
    if data["statusCode"].as_i64().unwrap_or(0) != 0 {
        return Err(sign_failure_str(&format!(
            "the listing answered statusCode {}",
            data["statusCode"].as_i64().unwrap_or_default()
        )));
    }

    let items = data["itemList"]
        .as_array()
        .map(|items| items.iter().map(listing_work).collect())
        .unwrap_or_default();
    let has_more = data["hasMore"].as_bool().unwrap_or(false);
    let next_cursor = has_more.then(|| {
        let next = data["cursor"]
            .as_i64()
            .map(|cursor| cursor.to_string())
            .or_else(|| data["cursor"].as_str().map(str::to_owned))
            .unwrap_or_default();
        PageCursor::new(format!("sec:{sec_uid}:{next}"))
    });
    Ok(PageBatch { items, next_cursor })
}

/// Splits a continuation cursor's embedded resolution (`sec:<secUid>:<cursor>`)
/// back into its parts — the grammar only this adapter reads.
fn split_embedded_cursor(cursor: &PageCursor) -> Option<(String, String)> {
    let rest = cursor.as_str().strip_prefix("sec:")?;
    let (sec_uid, page_cursor) = rest.split_once(':')?;
    Some((sec_uid.to_owned(), page_cursor.to_owned()))
}

/// The listing request's face: the shared web table plus the `secUid`,
/// `count`, and `cursor` key params, the session-read msToken last.
fn list_spec(
    sec_uid: &str,
    page_cursor: &str,
    web: &WebSession,
    config: &TiktokSignConfig,
) -> WebSendSpec {
    let mut query = web_param_table(config);
    query.push(("secUid".to_owned(), sec_uid.to_owned()));
    query.push(("count".to_owned(), PAGE_SIZE.to_string()));
    query.push(("cursor".to_owned(), page_cursor.to_owned()));
    query.push(("msToken".to_owned(), web.ms_token_param().to_owned()));
    WebSendSpec::get(POST_LIST_ENDPOINT, query)
}

/// Resolves an @handle to the platform-side `secUid` (module doc's
/// ASSUMPTION ledger): one signed user-detail round-trip carrying the
/// session's cookies, answered with the profile (`userInfo.user`) —
/// whose `privateAccount`/`secret` flags answer the J2-E2 visibility
/// signal before anything else, and whose `secUid` keys the listing.
async fn resolve_sec_uid(
    client: &reqwest::Client,
    web: &mut WebSession,
    handle: &str,
    config: &TiktokSignConfig,
) -> Result<AuthorId, AdapterError> {
    let answer = web_send_soft_refresh(
        client,
        web,
        |web| user_detail_spec(handle, web, config),
        LIST_BODY_CAP,
    )
    .await
    .map_err(|error| sign_failure_str(&format!("the resolution sign failed: {error}")))?;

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
            return Err(sign_failure_str(&format!(
                "the resolution endpoint answered {status}"
            )));
        }
        WebSendAnswer::Transport => {
            return Err(network_error("the resolution transport failed"));
        }
        WebSendAnswer::Unreadable => {
            return Err(sign_failure_str("the resolution body was unreadable"));
        }
        WebSendAnswer::EmptyBody => {
            return Err(sign_failure_str(
                "the resolution kept answering an empty body after the msToken refresh",
            ));
        }
        WebSendAnswer::Body(body) => match serde_json::from_slice::<Value>(&body) {
            Ok(data) if data.is_object() => data,
            _ => return Err(sign_failure_str("the resolution answered non-JSON")),
        },
    };

    if is_login_required(&data) {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }

    // The visibility signal first (module doc): a private account's posts
    // listing is not public — the J2 creation path's grey hint.
    let user = &data["userInfo"]["user"];
    if user["privateAccount"].as_bool().unwrap_or(false)
        || user["secret"].as_bool().unwrap_or(false)
    {
        return Err(AdapterError::TargetNotPublic {
            platform: PLATFORM,
            kind: TargetKind::AuthorPosts,
        });
    }

    match data["statusCode"].as_i64().unwrap_or(-1) {
        0 => {
            let sec_uid = user["secUid"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    sign_failure_str("the resolution carried no secUid (endpoint drift?)")
                })?;
            Ok(AuthorId::new(sec_uid))
        }
        // An unknown handle (module doc): the item-unavailable family.
        ITEM_UNAVAILABLE_CODE => Err(AdapterError::TargetNotFound {
            platform: PLATFORM,
            work_id: WorkId::new(handle),
        }),
        other => Err(sign_failure_str(&format!(
            "the resolution answered statusCode {other}"
        ))),
    }
}

/// The resolution request's face: the shared web table plus the
/// `uniqueId`, the session-read msToken last.
fn user_detail_spec(handle: &str, web: &WebSession, config: &TiktokSignConfig) -> WebSendSpec {
    let mut query = web_param_table(config);
    query.push(("uniqueId".to_owned(), handle.to_owned()));
    query.push(("msToken".to_owned(), web.ms_token_param().to_owned()));
    WebSendSpec::get(USER_DETAIL_ENDPOINT, query)
}

/// One listing entry → the standard [`WorkMeta`]: the full normalization
/// when the item is collectable, an identity-only stub when it is paid or
/// DRM-restricted (the douyin listing caliber — the item's own fetch
/// refuses it, so the refusal lands on the item, never on the page). The
/// audit payload is the entry's own JSON.
fn listing_work(item: &Value) -> WorkMeta {
    let work_id = WorkId::new(
        item["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or_default(),
    );
    match normalize_item_struct(item, &work_id) {
        Ok(meta) => with_audit(meta, &item.to_string()),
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
            let author = &item["author"];
            WorkMeta {
                platform: PLATFORM,
                work_id,
                work_type: WorkType::Video,
                author: AuthorMeta {
                    author_id: AuthorId::new(author["secUid"].as_str().unwrap_or_default()),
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
                published_at: item["createTime"].as_i64(),
                media: Vec::new(),
                raw_json: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor grammar round-trips: the embedded secUid and the page
    /// cursor survive the split, and a foreign spelling stays whole (no
    /// embedded resolution — the caller resolves again).
    #[test]
    fn the_cursor_grammar_round_trips() {
        let cursor = PageCursor::new("sec:MS4wLjABAAAA_synthetic-sec-uid-0001:20");
        let (sec_uid, page_cursor) = split_embedded_cursor(&cursor).expect("splits");
        assert_eq!(sec_uid, "MS4wLjABAAAA_synthetic-sec-uid-0001");
        assert_eq!(page_cursor, "20");

        // A plain cursor (the pre-resolution spelling a foreign caller
        // might hand over) carries no embedded id — the split answers
        // None and the walk resolves.
        assert!(split_embedded_cursor(&PageCursor::new("20")).is_none());
        assert!(split_embedded_cursor(&PageCursor::new("sec:only")).is_none());
    }
}
