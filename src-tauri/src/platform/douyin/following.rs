//! Douyin following listing (T 3.5, FR-DL-07 / J7 step 1): the
//! `list_following` implementation behind the adapter's
//! [`PlatformAdapter`] entry point — the logged-in account's followed
//! authors, paged for the J7 selection dialog.
//!
//! # The endpoint (the ASSUMPTION ledger)
//!
//! Rides the web chain's exact request shape — the a_bogus/X-Bogus
//! signature, the reference client's headers — the same machinery
//! [`list`] and [`meta`] sign with (`sign_web_query`, shared). The
//! reference client this repo mirrors has no pinned following lane, so
//! every endpoint fact below is an ASSUMPTION flagged for the L5
//! smoke; acceptance is mock-driven (the delivery workflow's rule).
//!
//! | Fact | Value | Note |
//! |---|---|---|
//! | Endpoint | `/aweme/v1/web/user/following/list/` | ASSUMPTION: the web route the profile page's 关注 tab drives. |
//! | Identity | the account's own `sec_user_id` | Resolved once per walk through the shared user-info route ([`super::list::resolve_own_sec_uid`]) — the `my_*` walks' own rule. |
//! | Paging | `offset` + `count` (20) | ASSUMPTION: the following list pages by offset, not by a time cursor; `has_more` gates the continuation. |
//! | Entries | `following_list[]` | ASSUMPTION: each entry carries `sec_uid` / `nickname` / `avatar_thumb.url_list[]` / `signature` — the J7 author card's 头像/昵称/简介 triple. |
//!
//! The continuation cursor embeds the walk's own sec_uid
//! (`sec:<id>:<offset>`, the `my_*` cursor's grammar) so later pages
//! skip the resolution. A session-less call is refused up front with
//! [`AdapterError::LoginExpired`]: the following list is the login's
//! own data, there is no anonymous shape to try.
//!
//! # Response translation (防腐层)
//!
//! `status_code == 0` + `following_list` → the page's authors, each
//! normalized into a [`FollowedAuthor`] whose `posts_url` is the
//! **canonical user-homepage link** (`https://www.douyin.com/user/<sec_uid>`)
//! — the URL this adapter's own parser round-trips into an
//! `author_posts` target for the same author, which is exactly what
//! the J7 expansion (step 4) stores per checked author; `has_more` →
//! the continuation cursor at the advanced offset. Failures follow the
//! listings' own table: 429 → [`AdapterError::RateLimited`] (with the
//! server's hint), transport → [`AdapterError::Network`], and every
//! other answered-but-unusable outcome (403/5xx, empty or non-JSON
//! body, `status_code != 0`) → [`AdapterError::SignFailure`] — ERR-01's
//! retryable bucket. The login-required markers
//! ([`is_login_required`], shared) answer
//! [`AdapterError::LoginExpired`]: the J7-E banner's own signal (the
//! selection keeps its loaded pages, the run never starts).
//!
//! # Session-safety discipline (INV-ACC-01)
//!
//! The Cookie header rides the signed request only — the one
//! sanctioned egress; no log line in this module carries it (the
//! [`AdapterSession`] wrapper cannot render, and this module logs
//! offsets and verdicts only).

use serde_json::Value;

use super::meta::{
    is_login_required, network_error, sign_failure_str, web_send_soft_refresh, WebRoute,
    WebSendAnswer, WebSendError, WebSendSpec, WebSession,
};
use super::sign::config::SignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorProfile, FollowedAuthor, FollowingBatch,
    PageCursor,
};

/// ASSUMPTION (module doc): the web following-list endpoint.
const FOLLOWING_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/user/following/list/";

/// The page size every following page requests (the listings' own
/// count; ASSUMPTION — see the module doc's ledger).
const PAGE_SIZE: i64 = 20;

/// ASSUMPTION (module doc): the following listing's source marker —
/// the profile page's 关注 tab's own spelling.
const SOURCE_TYPE: i64 = 4;

/// The response body cap (the listings' budget).
const FOLLOWING_BODY_CAP: usize = 4 * 1024 * 1024;

/// Collects one page of the logged-in account's following listing
/// (module doc: endpoint, translation, cursor). `cursor` is `None` for
/// the first page; `route` is the call's routing context (T U.18b's
/// degrade switch).
pub(crate) async fn list_following(
    client: &reqwest::Client,
    route: &WebRoute,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<FollowingBatch, AdapterError> {
    // The listing is the login's own data: no session, no anonymous
    // shape (the `my_*` walks' own rule).
    let Some(_session) = session else {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    };
    let config = SignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    let mut web = WebSession::from_session(session);

    // — the cursor: `sec:<id>:<offset>` (the `my_*` grammar) — the id
    //   embeds at the walk's start so later pages skip the resolution —
    let raw_cursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_default();
    let (carried_sec, offset) = parse_cursor(&raw_cursor);
    let sec_uid = match carried_sec {
        Some(sec_uid) => sec_uid,
        None => {
            // The walk's first page: resolve the own identity (the
            // shared user-info route — one unsigned round-trip).
            let resolved = super::list::resolve_own_sec_uid(client, &web).await?;
            resolved.as_str().to_owned()
        }
    };

    // — the request: the shared web param table plus the following
    //   walk's own key params, signed exactly like the listings —
    let mut params: Vec<(String, String)> = super::list::web_param_table()
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    params.extend([
        ("sec_user_id".to_owned(), sec_uid.clone()),
        ("offset".to_owned(), offset.to_string()),
        ("count".to_owned(), PAGE_SIZE.to_string()),
        ("source_type".to_owned(), SOURCE_TYPE.to_string()),
    ]);
    let answer = web_send_soft_refresh(
        client,
        &mut web,
        route,
        // The following face: the shared web param table plus this
        // walk's key params — session-free, so the builder ignores the
        // session (the soft refresh re-signs the same pairs).
        |_web| {
            WebSendSpec::get(
                FOLLOWING_ENDPOINT,
                params
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            )
        },
        &config,
        FOLLOWING_BODY_CAP,
    )
    .await
    .map_err(|error| match error {
        // The direct chain's own sign failure (the unchanged pre-seam
        // message).
        WebSendError::Sign(error) => {
            sign_failure_str(&format!("the following sign failed: {error}"))
        }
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
            return Err(sign_failure_str(&format!(
                "the following endpoint answered {status}"
            )));
        }
        WebSendAnswer::Transport => {
            return Err(network_error("the following transport failed"));
        }
        WebSendAnswer::Unreadable => {
            return Err(sign_failure_str("the following body was unreadable"));
        }
        WebSendAnswer::EmptyBody => {
            return Err(sign_failure_str(
                "the following kept answering an empty body after the msToken refresh",
            ));
        }
        WebSendAnswer::Body(body) => match serde_json::from_slice::<Value>(&body) {
            Ok(data) if data.is_object() => data,
            _ => return Err(sign_failure_str("the following answered non-JSON")),
        },
    };

    if is_login_required(&data) {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }
    let status_code = data["status_code"].as_i64().unwrap_or(0);
    if status_code != 0 {
        return Err(sign_failure_str(&format!(
            "the following answered status_code {status_code}"
        )));
    }

    let authors = following_authors(&data);
    let next_cursor =
        has_more(&data).then(|| PageCursor::new(format!("sec:{sec_uid}:{}", offset + PAGE_SIZE)));
    Ok(FollowingBatch {
        authors,
        next_cursor,
    })
}

/// The cursor's grammar (the `my_*` walks' own): `sec:<id>:<offset>`
/// — the id embedded at the walk's start, the offset advanced by the
/// page size each continuation. An empty or foreign-shaped token
/// degrades to the first page (`("None-sec", 0)`) — a malformed
/// continuation restarts the walk rather than failing it, the same
/// tolerance the `my_*` cursor's parser takes.
fn parse_cursor(raw: &str) -> (Option<String>, i64) {
    let (sec, offset) = raw
        .strip_prefix("sec:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(sec, offset)| {
            (
                (!sec.is_empty()).then(|| sec.to_owned()),
                offset.parse::<i64>().unwrap_or(0),
            )
        })
        .unwrap_or((None, 0));
    (sec, offset)
}

/// The page's authors (module doc's translation): each
/// `following_list` entry → a [`FollowedAuthor`] whose card data is
/// the entry's own 头像/昵称/简介 and whose `posts_url` is the canonical
/// user-homepage link — the URL the parser round-trips into the
/// `author_posts` target the expansion creates.
fn following_authors(data: &Value) -> Vec<FollowedAuthor> {
    data["following_list"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(followed_author)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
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

/// The continuation gate (module doc's ASSUMPTION: `has_more`, the
/// int-or-bool spelling the listings share).
fn has_more(data: &Value) -> bool {
    data["has_more"].as_i64().unwrap_or(0) != 0 || data["has_more"].as_bool().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor grammar round-trips: the id and the advanced offset
    /// survive one parse; a foreign token degrades to the first page.
    #[test]
    fn the_cursor_grammar_round_trips() {
        let built = format!("sec:MS4wLjABOWN:{}", 2 * PAGE_SIZE);
        assert_eq!(
            parse_cursor(&built),
            (Some("MS4wLjABOWN".to_owned()), 2 * PAGE_SIZE)
        );
        // The first page: empty or foreign-shaped.
        assert_eq!(parse_cursor(""), (None, 0));
        assert_eq!(parse_cursor("40"), (None, 0));
        assert_eq!(parse_cursor("sec:only-id"), (None, 0));
        // A malformed offset degrades to the first page, keeping the id.
        assert_eq!(
            parse_cursor("sec:MS4wLjABOWN:not-a-number"),
            (Some("MS4wLjABOWN".to_owned()), 0)
        );
    }

    /// The payload translation: the entries normalize into the J7
    /// author cards — 头像/昵称/简介 — and each `posts_url` is the
    /// user-homepage link the parser round-trips; entry-level faults
    /// (no sec_uid, an empty avatar list) never fail the page.
    #[test]
    fn the_following_entries_normalize() {
        let data = serde_json::json!({
            "status_code": 0,
            "has_more": 1,
            "following_list": [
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
        let authors = following_authors(&data);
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
        assert!(has_more(&data));
    }

    /// The continuation gate's two spellings (int / bool) and the
    /// absent marker's `false`.
    #[test]
    fn the_has_more_gate_reads_both_spellings() {
        assert!(has_more(&serde_json::json!({ "has_more": 1 })));
        assert!(has_more(&serde_json::json!({ "has_more": true })));
        assert!(!has_more(&serde_json::json!({ "has_more": 0 })));
        assert!(!has_more(&serde_json::json!({})));
    }
}
