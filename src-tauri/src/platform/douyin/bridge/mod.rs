//! Douyin page-bridge protocol (T U.18a + T U.18b; design
//! `phases/page-bridge-design.md` §4.2) — the Douzy page-bridge
//! protocol, all offline: pure data structures and pure functions, the
//! in-process async port, table-driven tests, zero WebView.
//!
//! What this module is:
//!
//! | File | Contents |
//! |---|---|
//! | [`request`] | [`BridgeRequest`] (P3's wire shape) + [`strip_sdk_params`] (P6) + the whitelist/size validations (P4/P8) |
//! | [`error`] | [`BridgeError`] — the seven-state machine (P9) and the `AdapterError` mapping (P10/P12) |
//! | [`numbers`] | int64-preserving body normalization (P7, `arbitrary_precision`) + P12's object gate |
//! | [`retry`] | the shared-tier retry ladder (P11: Argus terminal vs 5xx/empty-200 at 1/2/5s) |
//! | [`port`] | the [`PageBridge`] port + the [`NoBridge`] default + [`send_bridged`], the client-side lane (T U.18b) |
//! | this file | the 14-path [`WHITELIST`] (P4), the response face [`BridgeAnswer`] (P9), and the degrade switch's data plane (§4.3) |
//!
//! What this module deliberately is **not** (the red lines):
//!
//! - **No loopback server, no token** (design §4.5): the single-process
//!   form replaces the reference's shell↔sidecar HTTP channel with an
//!   in-process async port; there is nothing to authenticate. The serde
//!   shapes stay verbatim so a transport variant (`bridge/transport.rs`
//!   slot) can revive them without protocol rework.
//! - **No tauri/wry types, no windows, no eval**: every routing fact
//!   arrives as data ([`port::BridgeRouteFacts`] — the port answers the
//!   ownership, login-marker, and liveness arms app-side); the hidden
//!   window, the fetch hook, and the eval round-trip are T U.19's,
//!   implementing the port; the endpoint adoption (routing the §4.1
//!   table's five bridge-first endpoints in production) is T U.20's.
//! - **Zero runtime behavior change without an injected bridge**: the
//!   default [`NoBridge`] port answers every fact false, so every
//!   routing verdict is a direct verdict — the current signed chain
//!   answers, byte-identical.
//!
//! Wiring state (the waves against this module):
//!
//! - **T U.18a** (landed) — the protocol skeleton, the data half: every
//!   file above except [`port`].
//! - **T U.18b** (landed) — the [`port::PageBridge`] port trait + the
//!   [`port::NoBridge`] default + the router seam at `meta`'s
//!   `web_send_soft_refresh`: the unsigned face is built as today, then
//!   [`is_whitelisted`] → [`bridge_route`] → (on `Bridge`)
//!   [`BridgeRequest::new`] + [`BridgeRequest::validate`] + the port's
//!   `fetch`; on every other verdict, the current signed chain,
//!   byte-identical. Driven offline by scripted-answer mock bridges
//!   (design §5.2); production keeps [`port::NoBridge`] until T U.19/T
//!   U.20 inject the hidden-window client.
//! - **T U.19** — the hidden bridge window + the §4.4 hook (eval dispatch,
//!   `takeDone` polling, 64 KiB guard, 120s idle close): implements the
//!   port by feeding [`BridgeAnswer`]s into [`retry::RetryLadder`], then
//!   [`numbers::normalize_body`] and the shared `meta::is_login_required`
//!   classifier (P10's single source) for the [`BridgeError::NotLoggedIn`]
//!   state — the client-side lane ([`port::send_bridged`]) is the role it
//!   inherits.
//! - **T U.20** — the §4.1 alignment table's five bridge-first endpoints
//!   (detail / post / favorite / mix-aweme / music-aweme; `aweme/collect/`
//!   stays direct, D4).
//!
//! Evidence anchors: EB §3 (the loopback protocol face — whitelist, strip
//! list, limits), EC §D/§E (the state machine + failure table), T4 §3.2
//! (the `_request_json_gated` split — retry semantics), per the design
//! doc's citation map.

pub mod error;
pub mod numbers;
pub mod port;
pub mod request;
pub mod retry;

pub use error::BridgeError;
pub use port::{send_bridged, BridgeRouteFacts, BridgedSend, NoBridge, PageBridge};
pub use request::{
    strip_sdk_params, BridgeMethod, BridgeRequest, FlatParams, REQUEST_BODY_CAP, SDK_MANAGED_PARAMS,
};
pub use retry::{classify_answer, AnswerClass, RetryLadder, RetryStep, RETRY_DELAYS};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// The 14-path whitelist (P4)
// ---------------------------------------------------------------------------

/// The 14 `/aweme/v1/web/*` path whitelist (P4; EB §3 L83-90), cross-checked
/// against T4 §3.1's GATED 14 — one-to-one, zero gap (P13: the whitelist is
/// the routing decision's single source of truth; the PLAIN family follows
/// the direct chain unconditionally). The nine paths this repo does not
/// call yet (the collects / listcollection / mix / series / music-detail /
/// music-list families) are carried verbatim for protocol fidelity — they
/// have no callers today, so zero risk.
///
/// Every entry ends with `/`, the reference's URL form — which is what
/// makes the prefix match below segment-safe.
pub const WHITELIST: [&str; 14] = [
    "/aweme/v1/web/aweme/favorite/",
    "/aweme/v1/web/aweme/post/",
    "/aweme/v1/web/collects/list/",
    "/aweme/v1/web/collects/video/list/",
    "/aweme/v1/web/aweme/listcollection/",
    "/aweme/v1/web/mix/listcollection/",
    "/aweme/v1/web/mix/detail/",
    "/aweme/v1/web/mix/list/",
    "/aweme/v1/web/mix/aweme/",
    "/aweme/v1/web/series/list/",
    "/aweme/v1/web/music/detail/",
    "/aweme/v1/web/music/aweme/",
    "/aweme/v1/web/music/list/",
    "/aweme/v1/web/aweme/detail/",
];

/// Whether `path` is inside the 14-path whitelist (P4).
///
/// **Precise prefix semantics**: a path matches an entry when it equals
/// the entry or extends it — `entry` is the path's prefix. Because every
/// entry ends with `/`, a match can never split a segment:
/// `/aweme/v1/web/mix/listcollection/` matches its own entry, *not*
/// `/aweme/v1/web/mix/list/`, and `/aweme/v1/web/aweme/postX` matches
/// nothing. A path missing its trailing slash (`…/aweme/detail`, no `/`)
/// is outside — the reference's URL form always carries it, and the
/// whitelist is deliberately intolerant of near-misses.
pub fn is_whitelisted(path: &str) -> bool {
    WHITELIST.iter().any(|entry| path.starts_with(entry))
}

// ---------------------------------------------------------------------------
// The response face (P9's status/body passthrough)
// ---------------------------------------------------------------------------

/// One page-bridge answer (P9/§4.4): the HTTP status the page-side fetch
/// answered with, and the body **text** — unparsed, because the
/// precision-preserving parse is [`numbers::normalize_body`]'s job (P7),
/// and because the §4.4 hook carries the body as text (`Response.text()`
/// → a JSON-escaped string through `takeDone`), so no JavaScript number
/// parse ever touches the bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeAnswer {
    /// The HTTP status the page-side fetch answered with.
    pub status: u16,
    /// The raw body text (empty on an empty-200 answer).
    pub body: String,
}

impl BridgeAnswer {
    /// The anti-bot marker (P11 / EC §E): a 200 whose body is empty — zero
    /// bytes, the same marker the direct chain reads
    /// (`web_send_soft_refresh`'s `!body.is_empty()` gate), consumed by
    /// [`retry::classify_answer`] as a transient.
    pub fn is_empty_200(&self) -> bool {
        self.status == 200 && self.body.is_empty()
    }
}

// ---------------------------------------------------------------------------
// The degrade switch's data plane (§4.3 — the routing seam's data half)
// ---------------------------------------------------------------------------

/// The inputs the T U.18b router gathers before one GATED request (§4.3's
/// seam at `meta`'s `web_send_soft_refresh`: the path read off the
/// unsigned face the builder just built, the session from the run, the
/// rest from the port's facts).
/// Everything here is **data**: the router reads it (ownership from the
/// profile accounting, liveness from the bridge window, the session from
/// the run), this module decides on it. Nothing here opens a window or
/// clocks a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeRouteInput<'a> {
    /// The request's endpoint path (the `/aweme/v1/web/*` relative form —
    /// [`is_whitelisted`] matches it).
    pub path: &'a str,
    /// Whether the request rides a session at all (D3: an anonymous
    /// request never bridges — the current anonymous shape answers for
    /// it).
    pub has_session: bool,
    /// Whether the request's account is the hidden window's profile
    /// owner (D2: the last landed login; **unknown ownership counts as a
    /// mismatch** — the matrix's D2 arm — because an unowned profile's
    /// cookies are nobody's to spend).
    pub account_is_profile_owner: bool,
    /// Whether the profile carries a login-marker cookie (D1's fourth
    /// clause: without it the partition's page fetch would answer
    /// NOT_LOGGED_IN anyway — the request takes the direct chain and the
    /// existing classifiers decide).
    pub profile_logged_in: bool,
    /// Whether the bridge window is alive with its hook present (D5: a
    /// window that failed to open, failed to load, or lacks the hook is
    /// never routed to — direct with a cooled bridge marker).
    pub bridge_available: bool,
}

/// One routing verdict — one matrix row each (§3's degrade matrix, the
/// pre-flight rows; the mid-flight rows D6/D7/D8 are answer-path states
/// and live in [`error`] and [`retry`], not here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeRoute {
    /// D1 — every clause holds: the page-signed fetch through the bridge.
    Bridge,
    /// D4 — the path is outside the 14-path whitelist: the router's hard
    /// boundary, never bridged (P4/P13).
    NotWhitelisted,
    /// D3 — an anonymous request (no session): the current anonymous
    /// shape.
    Anonymous,
    /// D2 — the request's account is not the profile owner (or ownership
    /// is unknown).
    OwnerMismatch,
    /// D1's fourth clause — the profile carries no login marker:
    /// bridging would only produce NOT_LOGGED_IN, so the direct chain
    /// answers and its classifiers decide.
    ProfileLoggedOut,
    /// D5 — the bridge window is not usable (open/page-load/hook
    /// failure).
    BridgeUnavailable,
}

impl BridgeRoute {
    /// Whether the verdict is the direct chain (every row but D1) —
    /// the current signed chain, byte-identical, per the matrix's
    /// availability floor: no GATED request gets worse service than
    /// today.
    pub fn is_direct(&self) -> bool {
        !matches!(self, BridgeRoute::Bridge)
    }
}

/// The pure routing decision over [`BridgeRouteInput`] — §4.3's data
/// half. The clause order runs from the most static input to the most
/// volatile: the whitelist (a constant lookup) → session presence →
/// ownership → the profile's login marker → the window's liveness, so a
/// verdict names the **earliest** failing clause (D4 before D3 before D2
/// before D1's login clause before D5).
pub fn bridge_route(input: &BridgeRouteInput<'_>) -> BridgeRoute {
    if !is_whitelisted(input.path) {
        return BridgeRoute::NotWhitelisted;
    }
    if !input.has_session {
        return BridgeRoute::Anonymous;
    }
    if !input.account_is_profile_owner {
        return BridgeRoute::OwnerMismatch;
    }
    if !input.profile_logged_in {
        return BridgeRoute::ProfileLoggedOut;
    }
    if !input.bridge_available {
        return BridgeRoute::BridgeUnavailable;
    }
    BridgeRoute::Bridge
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U18A-A1: the whitelist is exactly the reference's 14 paths (EB §3
    /// L83-90), verbatim — no more, no fewer, no respelling.
    #[test]
    fn whitelist_is_exactly_the_fourteen_reference_paths() {
        let reference: [&str; 14] = [
            "/aweme/v1/web/aweme/favorite/",
            "/aweme/v1/web/aweme/post/",
            "/aweme/v1/web/collects/list/",
            "/aweme/v1/web/collects/video/list/",
            "/aweme/v1/web/aweme/listcollection/",
            "/aweme/v1/web/mix/listcollection/",
            "/aweme/v1/web/mix/detail/",
            "/aweme/v1/web/mix/list/",
            "/aweme/v1/web/mix/aweme/",
            "/aweme/v1/web/series/list/",
            "/aweme/v1/web/music/detail/",
            "/aweme/v1/web/music/aweme/",
            "/aweme/v1/web/music/list/",
            "/aweme/v1/web/aweme/detail/",
        ];
        assert_eq!(WHITELIST, reference);
    }

    /// U18A-A1: the matching table — every whitelisted path matches
    /// (exact + the segment-safe prefix extension), and the edge
    /// counter-cases (from §4.1's alignment table and the prefix
    /// semantics) do not.
    #[test]
    fn whitelist_matching_table() {
        // Every entry, exactly.
        for entry in WHITELIST {
            assert!(is_whitelisted(entry), "entry must match itself: {entry}");
        }
        // The prefix extension: a path extending an entry (a sub-path of
        // the endpoint family) still matches — the precise-prefix
        // semantics P4 names.
        assert!(is_whitelisted("/aweme/v1/web/aweme/detail/extra/segment/"));
        assert!(is_whitelisted("/aweme/v1/web/mix/aweme/1/"));
        // The segment-boundary pair: mix/listcollection matches its own
        // entry, never mix/list's — the trailing slash holds the boundary.
        assert!(is_whitelisted("/aweme/v1/web/mix/listcollection/"));
        assert!(is_whitelisted("/aweme/v1/web/mix/list/"));

        // The counter-cases — §4.1's alignment table supplies them:
        // the repo's own non-whitelisted endpoints…
        let rejections: [&str; 11] = [
            // …the D4 row: this repo's collections endpoint (not on the
            // reference's list; the collects family is a separate
            // endpoint decision, §4.1's note)…
            "/aweme/v1/web/aweme/collect/",
            // …the PLAIN-family endpoints (never bridged, P13)…
            "/aweme/v1/web/im/user/info/",
            "/aweme/v1/web/user/following/list/",
            // …segment near-misses: the trailing slash is the boundary…
            "/aweme/v1/web/aweme/postX",
            "/aweme/v1/web/aweme/posts/",
            "/aweme/v1/web/mix/listcollectionX/",
            "/aweme/v1/web/collect/list/",
            // …form near-misses: the leading/trailing slashes are the
            // reference's URL form…
            "aweme/v1/web/aweme/detail/",
            "/aweme/v1/web/aweme/detail",
            // …and the non-web domains are never relative web paths…
            "https://api.amemv.com/aweme/v1/aweme/detail/",
            // …and the degenerate inputs.
            "",
        ];
        for path in rejections {
            assert!(!is_whitelisted(path), "must reject: {path:?}");
        }
    }

    /// U18A-A5: the degrade-switch matrix (the data-plane rows) — one
    /// case per clause, plus the earliest-clause priority.
    #[test]
    fn bridge_route_matrix() {
        // D1, the positive row: every clause holds → the bridge.
        let d1 = BridgeRouteInput {
            path: "/aweme/v1/web/aweme/detail/",
            has_session: true,
            account_is_profile_owner: true,
            profile_logged_in: true,
            bridge_available: true,
        };
        assert_eq!(bridge_route(&d1), BridgeRoute::Bridge);
        assert!(!BridgeRoute::Bridge.is_direct());
        assert!(!bridge_route(&d1).is_direct());

        // One clause failing at a time — each row of the matrix.
        let matrix: &[(&str, BridgeRouteInput<'_>, BridgeRoute)] = &[
            (
                "D4: outside the whitelist",
                BridgeRouteInput {
                    path: "/aweme/v1/web/aweme/collect/",
                    has_session: true,
                    account_is_profile_owner: true,
                    profile_logged_in: true,
                    bridge_available: true,
                },
                BridgeRoute::NotWhitelisted,
            ),
            (
                "D3: anonymous (no session)",
                BridgeRouteInput {
                    path: "/aweme/v1/web/aweme/detail/",
                    has_session: false,
                    account_is_profile_owner: true,
                    profile_logged_in: true,
                    bridge_available: true,
                },
                BridgeRoute::Anonymous,
            ),
            (
                "D2: account is not the profile owner (ownership unknown counts as mismatch)",
                BridgeRouteInput {
                    path: "/aweme/v1/web/aweme/detail/",
                    has_session: true,
                    account_is_profile_owner: false,
                    profile_logged_in: true,
                    bridge_available: true,
                },
                BridgeRoute::OwnerMismatch,
            ),
            (
                "D1's login clause: profile has no login marker",
                BridgeRouteInput {
                    path: "/aweme/v1/web/aweme/detail/",
                    has_session: true,
                    account_is_profile_owner: true,
                    profile_logged_in: false,
                    bridge_available: true,
                },
                BridgeRoute::ProfileLoggedOut,
            ),
            (
                "D5: the bridge window is not usable",
                BridgeRouteInput {
                    path: "/aweme/v1/web/aweme/detail/",
                    has_session: true,
                    account_is_profile_owner: true,
                    profile_logged_in: true,
                    bridge_available: false,
                },
                BridgeRoute::BridgeUnavailable,
            ),
        ];
        for (label, input, expected) in matrix {
            assert_eq!(bridge_route(input), *expected, "row: {label}");
            assert!(expected.is_direct(), "every non-D1 row is direct: {label}");
        }

        // The clause priority: with several clauses failing at once, the
        // earliest (most static) clause names the verdict. The bases below
        // hold a whitelisted path so the checks after D4 exercise it.
        let whitelisted_base = BridgeRouteInput {
            path: "/aweme/v1/web/aweme/detail/",
            has_session: true,
            account_is_profile_owner: true,
            profile_logged_in: true,
            bridge_available: true,
        };
        // D4 first — even against every other clause failing…
        let all_failing = BridgeRouteInput {
            path: "/aweme/v1/web/aweme/collect/",
            ..whitelisted_base
        };
        assert_eq!(bridge_route(&all_failing), BridgeRoute::NotWhitelisted);
        // …then D3 over D2/D1/D5…
        let no_session_rest_failing = BridgeRouteInput {
            has_session: false,
            account_is_profile_owner: false,
            profile_logged_in: false,
            bridge_available: false,
            ..whitelisted_base
        };
        assert_eq!(
            bridge_route(&no_session_rest_failing),
            BridgeRoute::Anonymous
        );
        // …then D2 over the login/liveness clauses…
        let owner_mismatch_rest_failing = BridgeRouteInput {
            has_session: true,
            account_is_profile_owner: false,
            profile_logged_in: false,
            bridge_available: false,
            ..whitelisted_base
        };
        assert_eq!(
            bridge_route(&owner_mismatch_rest_failing),
            BridgeRoute::OwnerMismatch
        );
        // …then the login clause over liveness.
        let logged_out_window_dead = BridgeRouteInput {
            has_session: true,
            account_is_profile_owner: true,
            profile_logged_in: false,
            bridge_available: false,
            ..whitelisted_base
        };
        assert_eq!(
            bridge_route(&logged_out_window_dead),
            BridgeRoute::ProfileLoggedOut
        );
    }

    /// The response face's serde shape + the empty-200 marker.
    #[test]
    fn bridge_answer_face_and_marker() {
        let answer = BridgeAnswer {
            status: 200,
            body: r#"{"status_code":0}"#.to_owned(),
        };
        let wire = serde_json::to_string(&answer).expect("serializes");
        assert_eq!(wire, r#"{"status":200,"body":"{\"status_code\":0}"}"#);
        let back: BridgeAnswer = serde_json::from_str(&wire).expect("parses back");
        assert_eq!(back, answer);
        assert!(!answer.is_empty_200());

        // The marker: a 200 with an empty body — and only that.
        let empty_200 = BridgeAnswer {
            status: 200,
            body: String::new(),
        };
        assert!(empty_200.is_empty_200());
        assert!(!BridgeAnswer {
            status: 500,
            body: String::new(),
        }
        .is_empty_200());
        assert!(!BridgeAnswer {
            status: 200,
            body: "  ".to_owned(),
        }
        .is_empty_200());
    }
}
