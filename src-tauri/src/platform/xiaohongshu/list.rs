//! Xiaohongshu paged listings (T 5.4, FR-DL-02) — the listing face's own
//! honest **wall lane**: `list_page`'s implementation behind the adapter's
//! [`PlatformAdapter`] entry point.
//!
//! # The signature wall (the stop-the-line caliber)
//!
//! The author-posts endpoint of the same walled API family
//! ([`POSTS_ENDPOINT`] on `edith.xiaohongshu.com`) is **sampled as hidden
//! from unsigned requests**: the anonymous desktop face sampled a plain
//! **HTTP 404 `404 page not found`** — with and without a wrong
//! `x-s`/`x-t` pair (2026-12-15) — while the endpoint family is publicly
//! documented behind the same x-s/x-t signature gate (the detail face's
//! [`super::meta`] ledger owns the wall's full sampling evidence). The
//! sampled 404 therefore rides the wall family's bucket, never
//! [`AdapterError::TargetNotFound`]: the request never passed the gate,
//! so the listing's existence is unknown, not absent — the same
//! anti-lie rule [`super::meta`] states for the detail face.
//!
//! **No Xiaohongshu signature code exists here and none is ever
//! self-introduced** (the Lead's stop-and-report ruling — see
//! [`super::meta`]'s module doc). The honest lane this module ships: the
//! only kind the URL table derives (`author_posts`, from
//! `user/profile/{userId}` links) sends the **unsigned** request over
//! the real chain and translates the wall's answer through
//! [`super::meta::translate_wall`] — the explicit standard error
//! ([`AdapterError::SignFailure`] for the sampled family, the ERR-01
//! bucket). Like the detail lane, this lane has **no `Ok` path at all**.
//!
//! # The route (the capability declaration's honest half)
//!
//! Only the `author_posts` kind (no variant, keyed by an author id) has
//! a lane — the one kind the URL table derives. Every other kind refuses
//! up front with [`AdapterError::UnsupportedLink`], zero requests sent:
//! the all-false capability declaration never offers them, so the refusal
//! is the same answer the UI's trimmed options already imply (the
//! kuaishou route-check caliber).
//!
//! # The request face (ASSUMPTION ledger)
//!
//! The documented reference grammar rides the unsigned request: a POST
//! to `[POSTS_ENDPOINT]` with the `num` / `cursor` / `user_id` /
//! `image_formats` parameters in the URL query ([`posts_url`] — the
//! reference web client's own grammar; ASSUMPTION — the wall answers
//! before any parameter interpretation, so the grammar's exactness never
//! decides anything on this lane). Ids are alphanumeric by the URL
//! table's charset and the cursor is the platform's own verbatim token,
//! so the composition needs no percent-encoding on this family.
//!
//! # The cursor grammar
//!
//! The platform's own cursor verbatim: the first page requests `""` and
//! each page's answer would name the next token — the wall blocks every
//! page, so no cursor ever crosses a response. The cursor stays opaque
//! to every context except this adapter (the shared contract rule).

use super::bridge::{self, BridgedSend, XhsBridgeRoute};
use super::meta::{cookie_face, sign_failure_str, translate_wall, web_answer, WebRoute};
use super::sign::XiaohongshuSignConfig;
use crate::platform::contract::{
    AdapterError, AdapterSession, ListRequest, PageBatch, PageCursor, TargetKind,
};
use std::sync::Arc;

/// The web author-posts listing endpoint (ASSUMPTION ledger: the sampled
/// hidden-from-unsigned face — a plain 404 to the anonymous request).
pub(super) const POSTS_ENDPOINT: &str = "https://edith.xiaohongshu.com/api/sns/web/v1/user_posted";

/// The listing request URL for one author and cursor ([`POSTS_ENDPOINT`]
/// plus the reference web client's query grammar — module doc).
fn posts_url(user_id: &str, cursor: &str) -> String {
    format!("{POSTS_ENDPOINT}?num=30&cursor={cursor}&user_id={user_id}&image_formats=jpg,webp,avif")
}

/// Collects one page of a Xiaohongshu listing — the honest wall lane
/// (module doc: the route, the wall, the cursor grammar). Like the detail
/// lane, every answered outcome is the explicit standard error: the wall
/// blocks the listing face whole, so this lane has no `Ok` path at all.
pub(crate) async fn list_page(
    client: &reqwest::Client,
    bridge: &Arc<dyn bridge::PageBridge>,
    target: &ListRequest,
    cursor: Option<PageCursor>,
    session: Option<&AdapterSession>,
) -> Result<PageBatch, AdapterError> {
    // The route: only the URL table's own derived kind has a lane (module
    // doc — the capability declaration's honest half; a caller handing any
    // other kind over gets the same refusal the UI's trimmed options
    // already imply), and it must be keyed by an author id with no
    // variant riding along.
    if target.kind != TargetKind::AuthorPosts
        || target.variant.is_some()
        || target.author_id.is_none()
    {
        return Err(AdapterError::UnsupportedLink {
            url: target.kind.code().to_owned(),
        });
    }
    let user_id = target
        .author_id
        .as_ref()
        .expect("the route check guarantees the author id")
        .as_str()
        .to_owned();

    // The externalized platform parameters; a missing config is a hard stop
    // surfaced as SignFailure (the registration-time caliber in the module
    // docs of [`super::sign`]).
    let config = XiaohongshuSignConfig::load_default()
        .map_err(|error| sign_failure_str(&format!("the sign config failed to load: {error}")))?;
    let cookies = cookie_face(&config, session);

    // The platform's own cursor, `""` for the first page (module doc — the
    // wall blocks every page, so the token never crosses a response, but
    // the request grammar stays honest).
    let cursor = cursor
        .as_ref()
        .map(|cursor| cursor.as_str().to_owned())
        .unwrap_or_default();
    let url = posts_url(&user_id, &cursor);

    // T 5.8 (design §4.6): the bridge route seam — routed before
    // `web_answer`. NoBridge default → wall lane byte-identical.
    let route = WebRoute::for_call(bridge, session);
    if route.verdict(&url) == XhsBridgeRoute::Bridge {
        let query = url
            .split_once('?')
            .map(|(_, q)| q.to_owned())
            .unwrap_or_default();
        match route.send_via_bridge(POSTS_ENDPOINT, None, &query).await {
            BridgedSend::Delivered(response_body) => {
                return Err(sign_failure_str(&format!(
                    "the bridge delivered a body ({} bytes) but no happy-path schema exists yet",
                    response_body.len()
                )));
            }
            BridgedSend::Terminal(error) => return Err(error),
            BridgedSend::Degrade => {
                tracing::debug!("the page-bridge lane degraded; the wall lane answers");
            }
        }
    }

    let answer = web_answer(
        client,
        &cookies,
        reqwest::Method::POST,
        &url,
        None,
        "listing",
    )
    .await?;

    Err(translate_wall(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The request face: the query grammar carries the reference web
    /// client's own parameters and the platform's cursor verbatim (module
    /// doc — the grammar never decides anything on the walled lane, but
    /// it stays the face the future signature ruling will sign).
    #[test]
    fn the_query_grammar_carries_the_reference_parameters() {
        assert_eq!(
            posts_url("5ff0e6410000000001008400", ""),
            "https://edith.xiaohongshu.com/api/sns/web/v1/user_posted\
             ?num=30&cursor=&user_id=5ff0e6410000000001008400&image_formats=jpg,webp,avif"
        );
        assert_eq!(
            posts_url("5ff0e6410000000001008400", "platform-token"),
            "https://edith.xiaohongshu.com/api/sns/web/v1/user_posted\
             ?num=30&cursor=platform-token&user_id=5ff0e6410000000001008400&image_formats=jpg,webp,avif",
            "the platform's cursor rides verbatim"
        );
    }
}
