//! Douyin following listing (T 3.5, FR-DL-07 / J7 step 1; T 4.0's
//! crate-lane repair): the
//! `list_following` implementation behind the adapter's
//! [`PlatformAdapter`] entry point — the logged-in account's followed
//! authors, paged for the J7 selection dialog.
//!
//! # The endpoint (T 4.0 — reference-backed, the crate lane)
//!
//! The walk rides the `douyin-api` crate's `get_following_page` (the
//! reference's `get_following_page`, ported 1:1): the parameter table
//! is the crate's `default_query` plus the reference's own key params,
//! and the request is signed and retried by the crate's direct channel
//! (`a_bogus`/X-Bogus — a plain lane, never the Argus websign gate).
//! The call routes through [`api`]'s factory (the crate-error →
//! `AdapterError` mapping table lives in its module doc).
//!
//! | Fact | Value | Note |
//! |---|---|---|
//! | Endpoint | `/aweme/v1/web/user/following/list/` | ASSUMPTION: the web route the profile page's 关注 tab drives. |
//! | Identity | `user_id` + `sec_user_id`, both the account's own id | Resolved once per walk through the shared crate lane ([`super::list::resolve_own_sec_uid`]) — the `my_*` walks' own rule. |
//! | Params | `offset=0` + `count` (≤20) + `source_type=1` + `gps_access=0` + `address_book_access=0` + `min_change=0` | The reference's exact key-param shape (断链三's fix: the app-side lane's `source_type=4` and the three missing access markers are retired). |
//! | Paging | the **time cursor**: the response's `min_time` becomes the next request's `max_time` | The reference's own pagination (the app-side offset walk is retired — 断链三's second half; `has_more` gates the continuation). |
//! | Entries | `followings[]` / `follow_list[]` / `user_list[]` — three-key normalization | The crate's `_normalize_paged_response` shape; each entry carries `sec_uid` / `nickname` / `avatar_thumb.url_list[]` / `signature` — the J7 author card's 头像/昵称/简介 triple. |
//!
//! The continuation cursor embeds the walk's own sec_uid and the time
//! cursor (`sec:<id>:<max_time>`, the `my_*` cursor's grammar with the
//! time-cursor third segment) so later pages skip the resolution. A
//! session-less call is refused up front with
//! [`AdapterError::LoginExpired`]: the following list is the login's
//! own data, there is no anonymous shape to try.
//!
//! # Response translation (防腐层)
//!
//! The crate's normalized page → the page's authors, each
//! normalized into a [`FollowedAuthor`] whose `posts_url` is the
//! **canonical user-homepage link** (`https://www.douyin.com/user/<sec_uid>`)
//! — the URL this adapter's own parser round-trips into an
//! `author_posts` target for the same author, which is exactly what
//! the J7 expansion (step 4) stores per checked author; `has_more` →
//! the continuation cursor at the response's `min_time`. Failures
//! answer through [`api`]'s mapping table: the crate's
//! `LoginRequiredError` → [`AdapterError::LoginExpired`] (the J7-E
//! banner's own signal — the selection keeps its loaded pages, the run
//! never starts), the deterministic Argus rejection →
//! [`AdapterError::SignFailure`], and the failed-request family (the
//! crate's 1/2/5 s schedule burned through) →
//! [`AdapterError::SignFailure`] with its 429 arm answering
//! [`AdapterError::RateLimited`] — ERR-01's retryable bucket.
//!
//! # Session-safety discipline (INV-ACC-01)
//!
//! The Cookie header rides the signed request only — the one
//! sanctioned egress; no log line in this module carries it (the
//! [`AdapterSession`] wrapper cannot render, and this module logs
//! offsets and verdicts only).

use super::api::{ApiClientFactory, PagedLane};
use super::list::resolve_own_sec_uid;
use super::meta::{sign_failure_str, WebRoute};
use super::sign::config::SignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorProfile, FollowedAuthor, FollowingBatch,
    PageCursor,
};
use serde_json::Value;

/// The web following-list endpoint (module doc: the reference's own
/// lane — the crate's `get_following_page` drives it).
const FOLLOWING_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/user/following/list/";

/// Collects one page of the logged-in account's following listing
/// (module doc: endpoint, translation, cursor). `cursor` is `None` for
/// the first page; `route` is the call's routing context (T U.18b's
/// degrade switch).
pub(crate) async fn list_following(
    route: &WebRoute,
    api_hooks: &super::api::ApiClientHooks,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<FollowingBatch, AdapterError> {
    // The listing is the login's own data: no session, no anonymous
    // shape (the `my_*` walks' own rule).
    let Some(session) = session else {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    };
    let config = SignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    // The crate lane (T 4.0): the factory carries the app's salts, the
    // session's cookies and this call's routing context; the
    // own-identity resolution walks the shared `profile/self` lane
    // (module doc).
    let factory =
        ApiClientFactory::new(&config, Some(session.as_cookie_header()), route, api_hooks);

    // — the cursor: `sec:<id>:<max_time>` (the `my_*` grammar over the
    //   time cursor) — the id embeds at the walk's start so later
    //   pages skip the resolution —
    let raw_cursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_default();
    let (carried_sec, max_time) = parse_cursor(&raw_cursor);
    let sec_uid = match carried_sec {
        Some(sec_uid) => sec_uid,
        None => {
            // The walk's first page: resolve the own identity (the
            // shared crate lane — `profile/self`, one signed round-trip).
            let resolved = resolve_own_sec_uid(&factory).await?;
            resolved.as_str().to_owned()
        }
    };

    // — the crate lane's call: `get_following_page` under the app's
    //   routing matrix (a plain lane — the following path never enters
    //   the 14-path whitelist, so the client stays bridgeless and the
    //   crate's direct signed channel answers) —
    let (page, risk_status) = factory
        .call_paged(
            FOLLOWING_ENDPOINT,
            PagedLane::Following {
                sec_uid: sec_uid.as_str(),
            },
            max_time,
        )
        .await?;

    // — the translation (module doc's 防腐层): the deterministic Argus
    //   rejection first, then the failed-request family with its 429
    //   arm, then the entries and the time-cursor continuation —
    if let Some(failure) = &page.failure {
        return Err(sign_failure_str(&format!(
            "the following was rejected (HTTP {}): {}",
            failure.status, failure.detail
        )));
    }
    if page.items_missing {
        return Err(sign_failure_str(
            "the following answered a null list (a failed page, never an empty one)",
        ));
    }
    if douyin_api::client::page_request_failed(&page) {
        return Err(match risk_status {
            Some(429) => AdapterError::RateLimited {
                platform: PLATFORM,
                retry_after: None,
            },
            _ => sign_failure_str(
                "the following request failed (an empty answer or a non-zero status_code)",
            ),
        });
    }

    let authors = following_authors(&page.items);
    let next_cursor = page
        .has_more
        .then(|| PageCursor::new(format!("sec:{sec_uid}:{}", page.min_time)));
    Ok(FollowingBatch {
        authors,
        next_cursor,
    })
}

/// The cursor's grammar (the `my_*` walks' own, over the reference's
/// time cursor): `sec:<id>:<max_time>` — the id embedded at the walk's
/// start, the time cursor passed back as the next request's
/// `max_time`. An empty or foreign-shaped token degrades to the first
/// page (`(None, 0)`) — a malformed continuation restarts the walk
/// rather than failing it, the same tolerance the `my_*` cursor's
/// parser takes.
fn parse_cursor(raw: &str) -> (Option<String>, i64) {
    let (sec, max_time) = raw
        .strip_prefix("sec:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(sec, max_time)| {
            (
                (!sec.is_empty()).then(|| sec.to_owned()),
                max_time.parse::<i64>().unwrap_or(0),
            )
        })
        .unwrap_or((None, 0));
    (sec, max_time)
}

/// The page's authors (module doc's translation): each normalized
/// entry (the crate's three-key shape — `followings`/`follow_list`/
/// `user_list`) → a [`FollowedAuthor`] whose card data is the entry's
/// own 头像/昵称/简介 and whose `posts_url` is the canonical
/// user-homepage link — the URL the parser round-trips into the
/// `author_posts` target the expansion creates.
fn following_authors(items: &[Value]) -> Vec<FollowedAuthor> {
    items.iter().filter_map(followed_author).collect()
}

/// One following entry → the standard [`FollowedAuthor`]: entries with
/// no usable sec_uid are skipped (the page never fails on one bad
/// entry — the works listings' own tolerance for per-entry faults).
fn followed_author(entry: &Value) -> Option<FollowedAuthor> {
    let sec_uid = entry["sec_uid"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let nickname = entry["nickname"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    let avatar_url = entry["avatar_thumb"]["url_list"]
        .as_array()
        .and_then(|urls| {
            urls.iter()
                .filter_map(|url| url.as_str())
                .find(|url| !url.trim().is_empty())
        })
        .map(str::to_owned);
    let bio = entry["signature"]
        .as_str()
        .map(str::trim)
        .filter(|bio| !bio.is_empty())
        .map(str::to_owned);
    Some(FollowedAuthor {
        profile: AuthorProfile {
            author_id: AuthorId::new(sec_uid),
            nickname,
            avatar_url,
            bio,
        },
        posts_url: format!("https://www.douyin.com/user/{sec_uid}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use douyin_api::client::PagedResponse;

    /// The cursor grammar round-trips: the id and the time cursor
    /// survive one parse; a foreign token degrades to the first page.
    #[test]
    fn the_cursor_grammar_round_trips() {
        let built = format!("sec:MS4wLjABOWN:{}", 1_730_000_100);
        assert_eq!(
            parse_cursor(&built),
            (Some("MS4wLjABOWN".to_owned()), 1_730_000_100)
        );
        // The first page: empty or foreign-shaped.
        assert_eq!(parse_cursor(""), (None, 0));
        assert_eq!(parse_cursor("40"), (None, 0));
        assert_eq!(parse_cursor("sec:only-id"), (None, 0));
        // A malformed time cursor degrades to the first page, keeping
        // the id.
        assert_eq!(
            parse_cursor("sec:MS4wLjABOWN:not-a-number"),
            (Some("MS4wLjABOWN".to_owned()), 0)
        );
    }

    /// The payload translation: the entries normalize into the J7
    /// author cards — 头像/昵称/简介 — and each `posts_url` is the
    /// user-homepage link the parser round-trips; entry-level faults
    /// (no sec_uid, an empty avatar list) never fail the page. The
    /// three response keys (`followings` / `follow_list` / `user_list`)
    /// all normalize into the same entries (the crate's own
    /// three-key shape, pinned here through `PagedResponse::normalize`).
    #[test]
    fn the_following_entries_normalize() {
        let data = serde_json::json!({
            "status_code": 0,
            "has_more": 1,
            "followings": [
                {
                    "sec_uid": "MS4wLjABOWN1",
                    "nickname": "关注作者一",
                    "avatar_thumb": { "url_list": ["https://cdn.example/a.jpg", ""] },
                    "signature": "  简介  "
                },
                { "nickname": "no-sec-uid-entry", "signature": "skipped" },
                { "sec_uid": "MS4wLjABOWN2" }
            ]
        });
        let page = PagedResponse::normalize(&data, &["followings", "follow_list", "user_list"]);
        let authors = following_authors(&page.items);
        assert_eq!(authors.len(), 2, "the sec-less entry is skipped");
        assert_eq!(authors[0].profile.author_id.as_str(), "MS4wLjABOWN1");
        assert_eq!(authors[0].profile.nickname, "关注作者一");
        assert_eq!(
            authors[0].profile.avatar_url.as_deref(),
            Some("https://cdn.example/a.jpg")
        );
        assert_eq!(authors[0].profile.bio.as_deref(), Some("简介"));
        assert_eq!(
            authors[0].posts_url,
            "https://www.douyin.com/user/MS4wLjABOWN1"
        );
        // The nickname-less entry keeps the page alive with the
        // fallback spelling; the bio/avatar are absent, not `unknown`.
        assert_eq!(authors[1].profile.nickname, "unknown");
        assert_eq!(authors[1].profile.avatar_url, None);
        assert_eq!(authors[1].profile.bio, None);
        assert!(page.has_more, "the int spelling of has_more normalizes");
    }

    /// The three response keys normalize into the same entries, and
    /// the continuation gate's two spellings (int / bool) and the
    /// absent marker's `false` (the crate's own normalization — pinned
    /// here at the app's translation boundary).
    #[test]
    fn the_has_more_gate_reads_both_spellings() {
        let keys = ["followings", "follow_list", "user_list"];
        for key in keys {
            let body: Value = serde_json::from_str(&format!(
                r#"{{"status_code":0,"{key}":[{{"sec_uid":"MS4wLjABOWN1"}}]}}"#
            ))
            .expect("the per-key body parses");
            let page = PagedResponse::normalize(&body, &["followings", "follow_list", "user_list"]);
            assert_eq!(page.items.len(), 1, "the {key} key normalizes");
        }
        let gate = |body: Value| PagedResponse::normalize(&body, &[]).has_more;
        assert!(gate(serde_json::json!({ "has_more": 1 })));
        assert!(gate(serde_json::json!({ "has_more": true })));
        assert!(!gate(serde_json::json!({ "has_more": 0 })));
        assert!(!gate(serde_json::json!({})));
    }
}
