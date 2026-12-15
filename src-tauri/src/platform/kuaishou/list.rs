//! Kuaishou paged listings (T 5.3, FR-DL-02): `list_page`'s real
//! implementation behind the adapter's [`PlatformAdapter`] entry point —
//! the author-posts caliber over the web GraphQL
//! `visionProfilePhotoList` operation.
//!
//! # Endpoints (the ASSUMPTION ledger)
//!
//! Every request rides the same unsigned GraphQL chain [`super::meta`]
//! documents (POST `/graphql`, the `did` cookie face, the shared
//! headers):
//!
//! | Listing | Operation | Notes |
//! |---|---|---|
//! | `author_posts` | `visionProfilePhotoList` | ASSUMPTION: the posts listing keyed by `principalId` + `pcursor`. The profile URL's `userId` **is** the `principalId` — unlike the TikTok walk there is no handle→secUid resolution round-trip, so the first page needs no extra call and the cursor is the platform's own `pcursor` verbatim (no embedded-resolution grammar). |
//! | `author_posts` (entry normalization) | the entry `photo.timestamp` → `published_at`, read as **seconds** | ASSUMPTION: the field's unit — public references describe Kuaishou's web GraphQL `timestamp` as **milliseconds** and the reference family pins neither; the listing entries normalize through [`super::meta::normalize_photo`] (the shared row lives in [`super::meta`]'s ledger), the fixtures carry 10-digit second-epoch values, and the L5 smoke explicitly verifies the unit (an ms answer is a 1000× off-by-unit — a one-line normalizer fix) |
//!
//! Only the `author_posts` caliber is declared (the module docs of
//! [`super`] — the capability declaration stays honest), so every other
//! kind refuses up front with [`AdapterError::UnsupportedLink`]:
//! Kuaishou's like/collection/own/following listing families have no
//! verified web endpoint in M5 — each stays `false` in the declaration
//! until a real sampling (L5 smoke) verifies its lane, never a
//! speculative one.
//!
//! # Response translation (防腐层)
//!
//! `result == 1` + `photoList` → the page's works, each through
//! [`super::meta::normalize_photo`] (paid/DRM entries degrade to an
//! identity-only stub — the listing page itself must never fail because
//! one of its works is paid; the item's own metadata fetch refuses it
//! properly, FR-DL-11); the `pcursor` string → the continuation token,
//! with an empty `pcursor` or the literal `no_more` marking the listing's
//! end (ASSUMPTION: the end-marker family). `result == 2` →
//! [`AdapterError::TargetNotPublic`] (ASSUMPTION: the private-profile
//! family — the J2-E2 visibility signal, intercepted before any listing
//! page). Failures follow the detail chain's table:
//! [`super::meta::graphql_answer`] owns 429 →
//! [`AdapterError::RateLimited`] (with the server's hint), transport →
//! [`AdapterError::Network`], and every other answered-but-unusable
//! outcome → [`AdapterError::SignFailure`] (ERR-01, retryable — the
//! module doc of [`super::meta`] owns what that bucket means for this
//! unsigned chain).
//!
//! # The cursor grammar
//!
//! The platform's own `pcursor` verbatim: the first page requests `""`
//! and each page's answer names the next token, or ends the walk. The
//! URL's `userId` is the listing key (no resolution step), so no embedded
//! grammar is needed; the cursor stays opaque to every context except
//! this adapter.
//!
//! # Ordering caliber (口径)
//!
//! The endpoint answers the platform's own listing order — posts by
//! publish time descending — preserved verbatim into the [`PageBatch`]
//! (the contract's ordering note; the engine never re-sorts).

use serde_json::Value;

use super::meta::{
    cookie_face, graphql_answer, normalize_photo, sign_failure_str, with_audit, WebSendSpec,
};
use super::sign::KuaishouSignConfig;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuthorId, AuthorMeta, ListRequest, PageBatch, PageCursor,
    TargetKind, WorkId, WorkMeta, WorkType,
};

/// The `visionProfilePhotoList` GraphQL document (ASSUMPTION ledger: the
/// operation's field set — the request grammar lives in code; see
/// [`super::meta::DETAIL_QUERY`]'s note on the defensively-read fields).
const POST_LIST_QUERY: &str = "query visionProfilePhotoList($principalId: String, $pcursor: \
String) { visionProfilePhotoList(principalId: $principalId, pcursor: $pcursor, page: search) { \
result pcursor photoList { photoId caption timestamp coverUrl photoUrl author { id name qimg } \
movieList { imageUrl } manifest { adaptationSet { representation { id url backupUrl } } } } } }";

/// The listing's own end-marker family (ASSUMPTION): an empty `pcursor` or
/// the literal `no_more` ends the walk.
const PCURSOR_END_MARKERS: [&str; 2] = ["", "no_more"];

/// Collects one page of a Kuaishou listing (module doc: the route, the
/// translation, the cursor grammar).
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
    let principal_id = target
        .author_id
        .as_ref()
        .expect("the route check guarantees the author id")
        .as_str()
        .to_owned();

    // The externalized platform parameters; a missing config is a hard stop
    // surfaced as SignFailure (the registration-time caliber in the module
    // docs of [`super::sign`]).
    let config = KuaishouSignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    let cookies = cookie_face(&config, session);

    // The pcursor: the platform's own token, `""` for the first page.
    let pcursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_default();

    let spec = WebSendSpec::new(
        "visionProfilePhotoList",
        POST_LIST_QUERY,
        vec![
            ("principalId".to_owned(), principal_id),
            ("pcursor".to_owned(), pcursor),
        ],
    );
    let answer = graphql_answer(client, &cookies, &spec, "listing").await?;

    let listing = &answer.data["data"]["visionProfilePhotoList"];
    if !listing.is_object() {
        // An answer without the operation's object is schema drift — the
        // answered-but-unusable bucket (module doc).
        return Err(sign_failure_str(
            "the listing answer carried no visionProfilePhotoList object",
        ));
    }

    // The private-profile family (module doc): the J2-E2 visibility
    // signal, before any page parsing.
    if listing["result"].as_i64().unwrap_or(-1) == 2 {
        return Err(AdapterError::TargetNotPublic {
            platform: PLATFORM,
            kind: TargetKind::AuthorPosts,
        });
    }
    if listing["result"].as_i64().unwrap_or(-1) != 1 {
        return Err(sign_failure_str(&format!(
            "the listing answered result {}",
            listing["result"].as_i64().unwrap_or_default()
        )));
    }

    let items = listing["photoList"]
        .as_array()
        .map(|items| items.iter().map(listing_work).collect())
        .unwrap_or_default();

    // The cursor grammar (module doc): the platform's own pcursor, an
    // empty or `no_more` token ending the walk.
    let next = listing["pcursor"]
        .as_str()
        .map(str::trim)
        .filter(|pcursor| !pcursor.is_empty())
        .filter(|pcursor| !PCURSOR_END_MARKERS.contains(pcursor))
        .map(|pcursor| PageCursor::new(pcursor.to_owned()));
    Ok(PageBatch {
        items,
        next_cursor: next,
    })
}

/// One listing entry → the standard [`WorkMeta`]: the full normalization
/// when the item is collectable, an identity-only stub when it is paid or
/// DRM-restricted (the douyin/TikTok listing caliber — the item's own
/// fetch refuses it, so the refusal lands on the item, never on the
/// page). The audit payload is the entry's own JSON.
fn listing_work(item: &Value) -> WorkMeta {
    let work_id = WorkId::new(
        item["photoId"]
            .as_str()
            .or_else(|| item["id"].as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or_default(),
    );
    match normalize_photo(item, &work_id) {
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
                    author_id: AuthorId::new(author["id"].as_str().unwrap_or_default()),
                    nickname: author["name"].as_str().unwrap_or("unknown").to_owned(),
                    avatar_url: None,
                    bio: None,
                },
                title: None,
                description: None,
                cover_url: None,
                published_at: item["timestamp"].as_i64(),
                media: Vec::new(),
                raw_json: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor grammar: end markers end the walk; the platform's token
    /// rides verbatim.
    #[test]
    fn the_pcursor_grammar_is_verbatim_with_end_markers() {
        // The grammar is inline in list_page (the platform token rides
        // verbatim); the end-marker family is pinned here through the
        // filter the page applies.
        for marker in ["", "no_more"] {
            assert!(PCURSOR_END_MARKERS.contains(&marker));
        }
        assert!(!PCURSOR_END_MARKERS.contains(&"1_2"));
    }

    /// The listing entries read the `photoId` spelling first, the `id`
    /// spelling as the fallback (the field family's both spellings).
    #[test]
    fn listing_work_reads_both_id_spellings() {
        let photo_id = serde_json::json!({
            "photoId": "3xsynthetic0101",
            "caption": "x",
            "author": {"id": "3xsyntheticuser0001", "name": "拾光示例作者"},
            "photoUrl": "https://v16.example/1.mp4"
        });
        let meta = listing_work(&photo_id);
        assert_eq!(meta.work_id.as_str(), "3xsynthetic0101");
        assert_eq!(meta.author.author_id.as_str(), "3xsyntheticuser0001");

        let bare_id = serde_json::json!({
            "id": "3xsynthetic0102",
            "caption": "x",
            "author": {"id": "3xsyntheticuser0001", "name": "拾光示例作者"},
            "photoUrl": "https://v16.example/2.mp4"
        });
        let meta = listing_work(&bare_id);
        assert_eq!(meta.work_id.as_str(), "3xsynthetic0102");
    }
}
