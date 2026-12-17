//! Xiaohongshu page-bridge protocol (T 5.8, design
//! `phases/design/xiaohongshu-signature-bridge-design.md` §4) — the
//! Xiaohongshu page-bridge protocol skeleton, all offline: pure data
//! structures and pure functions, the in-process async port, table-driven
//! tests, zero WebView.
//!
//! **Mirror-not-share** (design §5.2): the douyin `PageBridge` seam is a
//! design pattern, not a platform-generic type — its lane hardcodes
//! `douyin::PLATFORM`, its whitelist is douyin's 14 `/aweme/v1/web/*`
//! paths, its login classifier reads douyin's 2483 markers, and its
//! window implementation binds douyin domains. Xiaohongshu implements
//! its own independent copy here, every type local to
//! `platform/xiaohongshu/bridge/`. The douyin bridge is never touched.
//!
//! What this module is:
//!
//! | File | Contents |
//! |---|---|
//! | [`request`] | [`BridgeRequest`] (P3's wire shape, Xiaohongshu's JSON-POST form) + the whitelist/size validations (P4/P8) |
//! | [`error`] | [`BridgeError`] — the state machine (P9, adapted: `SignatureFnMissing` replaces `NotLoggedIn`, `SignatureRejected` added) and the `AdapterError` mapping (P10/P12) |
//! | [`numbers`] | int64-preserving body normalization (P7, `arbitrary_precision` — crate-global) + P12's object gate |
//! | [`retry`] | the retry ladder (P11 adapted: 406 with a page signature = `SignatureRejected` terminal; `sign-fn-missing`/`sign-fn-error` never retry) |
//! | [`port`] | the [`PageBridge`] port + the [`NoBridge`] default + [`send_bridged`], the client-side lane (T 5.8's route seam) |
//! | this file | the 2-path [`WHITELIST`] (P4 — `/api/sns/web/v1/feed`, `/api/sns/web/v1/user_posted`), the response face [`BridgeAnswer`] (P9), and the degrade switch's data plane (§4.6) |
//!
//! What this module deliberately is **not**:
//!
//! - **No loopback server, no token** (design §5.1): the single-process
//!   in-process port replaces any shell↔sidecar channel.
//! - **No tauri/wry types, no windows, no eval**: every routing fact
//!   arrives as data; the hidden window is T 5.9's `window.rs`.
//! - **Zero runtime behavior change without an injected bridge**: the
//!   default [`NoBridge`] port answers every fact false, so every routing
//!   verdict falls to the wall lane — the current behavior,
//!   byte-identical.
//!
//! # The degrade matrix (X table; design §4.6)
//!
//! The "direct chain" for Xiaohongshu is the **wall lane** (not douyin's
//! signed chain): every non-`Bridge` verdict walks the existing unsigned
//! wall lane, which answers `SignFailure` for every outcome. The
//! degrade-to-wall is the structural fallback — availability never drops
//! below the honest wall.
//!
//! | # | Scene | Verdict | Behavior |
//! |---|---|---|---|
//! | X1 | Whitelisted + anonymous (no session) + bridge live + sign-fn present | `Bridge` | Page-signed fetch |
//! | X2 | Carries a session | `Sessioned` (wall lane) | Wall lane byte-identical — page can't spend the session's cookies |
//! | X3 | Outside the whitelist | `NotWhitelisted` (wall lane) | Wall lane |
//! | X4 | Open/load/sign-fn failure | `BridgeUnavailable` (wall lane + cooldown) | Wall lane, bridge cooled |
//! | X5 | Bridge timeout / renderer gone | `BridgeGone` (wall lane) | Wall lane |
//! | X6 | Ladder exhausted | wall lane (D7) | Wall lane |
//! | X7 | 200 but suspected login gate | `SignFailure` (detail: login-needed) | Never `LoginExpired` |
//! | X8 | Non-object/non-JSON body | `SignFailure` (BadResponse) | Mirror P12 |

pub mod error;
pub mod mock;
pub mod numbers;
pub mod port;
pub mod request;
pub mod retry;
pub mod window;

pub use error::BridgeError;
pub use numbers::normalize_body;
pub use port::{send_bridged, BridgedSend, NoBridge, PageBridge, XhsBridgeRouteFacts};
pub use request::{BridgeRequest, REQUEST_BODY_CAP};
pub use retry::{classify_answer, AnswerClass, RetryLadder, RetryStep, RETRY_DELAYS};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// The 2-path whitelist (P4 — design §4.2)
// ---------------------------------------------------------------------------

/// The two `edith.xiaohongshu.com` API paths the bridge whitelists (P4,
/// design §4.2): the note-detail feed endpoint and the author-posts
/// listing endpoint — the only two endpoints the wall-lane sampling
/// observed. Expansion is one constant edit.
///
/// **No trailing slash** (unlike douyin's 14-path list): Xiaohongshu's
/// endpoints carry no trailing slash in their reference form, so the
/// match semantics are "equals or segment-boundary extension"
/// (`path == entry || path.starts_with("{entry}/")`) — a near-miss like
/// `/api/sns/web/v1/feedX` does not match.
pub const WHITELIST: [&str; 2] = ["/api/sns/web/v1/feed", "/api/sns/web/v1/user_posted"];

/// Whether `path` is inside the 2-path whitelist (P4).
///
/// **Segment-boundary match**: a path matches an entry when it equals
/// the entry or extends it with a `/` segment boundary — so
/// `/api/sns/web/v1/feed` matches, `/api/sns/web/v1/feed/sub` matches,
/// but `/api/sns/web/v1/feedX` does not (no segment boundary).
pub fn is_whitelisted(path: &str) -> bool {
    WHITELIST
        .iter()
        .any(|entry| path == *entry || path.starts_with(&format!("{entry}/")))
}

// ---------------------------------------------------------------------------
// The response face (P9's status/body passthrough)
// ---------------------------------------------------------------------------

/// One page-bridge answer (P9/§4.3): the HTTP status the page-side fetch
/// answered with, and the body **text** — unparsed, because the
/// precision-preserving parse is [`numbers::normalize_body`]'s job (P7),
/// and because the hook carries the body as text (`Response.text()` → a
/// JSON-escaped string through `takeDone`), so no JavaScript number
/// parse ever touches the bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeAnswer {
    /// The HTTP status the page-side fetch answered with.
    pub status: u16,
    /// The raw body text (empty on an empty-200 answer).
    pub body: String,
}

impl BridgeAnswer {
    /// The anti-bot marker (P11): a 200 whose body is empty — consumed by
    /// [`retry::classify_answer`] as a transient.
    pub fn is_empty_200(&self) -> bool {
        self.status == 200 && self.body.is_empty()
    }
}

// ---------------------------------------------------------------------------
// The degrade switch's data plane (§4.6 — the routing seam's data half)
// ---------------------------------------------------------------------------

/// The inputs the route seam gathers before one request (§4.6's seam at
/// `meta`'s `web_answer` call: the path read off the endpoint, the session
/// from the run, the rest from the port's facts). Everything here is
/// **data**: the router reads it, this module decides on it. Nothing here
/// opens a window or clocks a timer.
///
/// **Anonymous-only lane** (design §4.5): Xiaohongshu has no login face,
/// so the bridge serves anonymous requests only — a session-carrying
/// request always walks the wall lane (the page can't spend the session's
/// cookies, and the bridge data would not be that account's data — no
/// 冒领). This is the **inverse** of douyin's D3 (anonymous never
/// bridges): both are honest, the matrix makes the difference explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XhsBridgeRouteInput<'a> {
    /// The request's endpoint path (the `/api/sns/web/v1/*` relative form
    /// — [`is_whitelisted`] matches it).
    pub path: &'a str,
    /// Whether the request rides a session (X2: a sessioned request never
    /// bridges — the wall lane answers for it, byte-identical).
    pub has_session: bool,
    /// Whether the bridge window is alive with the hook present and the
    /// signature function in position (X4: a window that failed to open,
    /// failed to load, lacks the hook, or whose signature function is not
    /// yet found is never routed to).
    pub bridge_available: bool,
}

/// One routing verdict — one X-matrix row each (§4.6's degrade matrix,
/// the pre-flight rows; the mid-flight rows X5/X6/X7/X8 are answer-path
/// states and live in [`error`] and [`retry`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XhsBridgeRoute {
    /// X1 — every clause holds: the page-signed fetch through the bridge.
    Bridge,
    /// X3 — the path is outside the 2-path whitelist: the router's hard
    /// boundary, never bridged (P4/P13).
    NotWhitelisted,
    /// X2 — a sessioned request: the wall lane (page can't spend the
    /// session's cookies — no 冒领).
    Sessioned,
    /// X4 — the bridge window is not usable (open/load/sign-fn failure).
    BridgeUnavailable,
}

impl XhsBridgeRoute {
    /// Whether the verdict is the wall lane (every row but X1) — the
    /// current unsigned wall lane, byte-identical, per the matrix's
    /// availability floor: no request gets worse service than today.
    pub fn is_wall_lane(&self) -> bool {
        !matches!(self, XhsBridgeRoute::Bridge)
    }
}

/// The pure routing decision over [`XhsBridgeRouteInput`] — §4.6's data
/// half. The clause order: the whitelist (a constant lookup) → session
/// presence → the window's liveness, so a verdict names the **earliest**
/// failing clause (X3 before X2 before X4).
pub fn xhs_bridge_route(input: &XhsBridgeRouteInput<'_>) -> XhsBridgeRoute {
    if !is_whitelisted(input.path) {
        return XhsBridgeRoute::NotWhitelisted;
    }
    if input.has_session {
        return XhsBridgeRoute::Sessioned;
    }
    if !input.bridge_available {
        return XhsBridgeRoute::BridgeUnavailable;
    }
    XhsBridgeRoute::Bridge
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whitelist is exactly the two reference paths (design §4.2).
    #[test]
    fn whitelist_is_exactly_the_two_reference_paths() {
        let reference: [&str; 2] = ["/api/sns/web/v1/feed", "/api/sns/web/v1/user_posted"];
        assert_eq!(WHITELIST, reference);
    }

    /// The matching table — every whitelisted path matches (exact + the
    /// segment-safe extension), and the edge counter-cases do not.
    #[test]
    fn whitelist_matching_table() {
        // Every entry, exactly.
        for entry in WHITELIST {
            assert!(is_whitelisted(entry), "entry must match itself: {entry}");
        }
        // The segment-boundary extension: a sub-path still matches.
        assert!(is_whitelisted("/api/sns/web/v1/feed/sub"));
        assert!(is_whitelisted("/api/sns/web/v1/user_posted/page"));

        // The counter-cases:
        let rejections: [&str; 7] = [
            // Segment near-misses — no trailing slash on the entries,
            // so a suffix without a `/` boundary does not match.
            "/api/sns/web/v1/feedX",
            "/api/sns/web/v1/user_postedX",
            // Other API paths.
            "/api/sns/web/v1/search_notes",
            "/api/sns/web/v1/comment/list",
            // Leading slash missing.
            "api/sns/web/v1/feed",
            // Different family entirely.
            "/aweme/v1/web/aweme/detail/",
            // Degenerate.
            "",
        ];
        for path in rejections {
            assert!(!is_whitelisted(path), "must reject: {path:?}");
        }
    }

    /// The degrade-switch matrix (the data-plane rows) — one case per
    /// clause, plus the earliest-clause priority.
    #[test]
    fn xhs_bridge_route_matrix() {
        // X1, the positive row: every clause holds → the bridge.
        let x1 = XhsBridgeRouteInput {
            path: "/api/sns/web/v1/feed",
            has_session: false,
            bridge_available: true,
        };
        assert_eq!(xhs_bridge_route(&x1), XhsBridgeRoute::Bridge);
        assert!(!XhsBridgeRoute::Bridge.is_wall_lane());

        // One clause failing at a time — each row of the matrix.
        let matrix: &[(&str, XhsBridgeRouteInput<'_>, XhsBridgeRoute)] = &[
            (
                "X3: outside the whitelist",
                XhsBridgeRouteInput {
                    path: "/api/sns/web/v1/search_notes",
                    has_session: false,
                    bridge_available: true,
                },
                XhsBridgeRoute::NotWhitelisted,
            ),
            (
                "X2: sessioned request (never bridges — page can't spend session cookies)",
                XhsBridgeRouteInput {
                    path: "/api/sns/web/v1/feed",
                    has_session: true,
                    bridge_available: true,
                },
                XhsBridgeRoute::Sessioned,
            ),
            (
                "X4: the bridge window is not usable",
                XhsBridgeRouteInput {
                    path: "/api/sns/web/v1/feed",
                    has_session: false,
                    bridge_available: false,
                },
                XhsBridgeRoute::BridgeUnavailable,
            ),
        ];
        for (label, input, expected) in matrix {
            assert_eq!(xhs_bridge_route(input), *expected, "row: {label}");
            assert!(
                expected.is_wall_lane(),
                "every non-X1 row is wall lane: {label}"
            );
        }

        // The clause priority: with several clauses failing at once, the
        // earliest (most static) clause names the verdict.
        let all_failing = XhsBridgeRouteInput {
            path: "/api/sns/web/v1/search_notes",
            has_session: true,
            bridge_available: false,
        };
        assert_eq!(
            xhs_bridge_route(&all_failing),
            XhsBridgeRoute::NotWhitelisted
        );

        let whitelisted_sessioned_unavailable = XhsBridgeRouteInput {
            path: "/api/sns/web/v1/feed",
            has_session: true,
            bridge_available: false,
        };
        assert_eq!(
            xhs_bridge_route(&whitelisted_sessioned_unavailable),
            XhsBridgeRoute::Sessioned
        );
    }

    /// The response face's serde shape + the empty-200 marker.
    #[test]
    fn bridge_answer_face_and_marker() {
        let answer = BridgeAnswer {
            status: 200,
            body: r#"{"code":0}"#.to_owned(),
        };
        let wire = serde_json::to_string(&answer).expect("serializes");
        assert_eq!(wire, r#"{"status":200,"body":"{\"code\":0}"}"#);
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
