//! Error and failure-classification types of the douyin API client.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `core/api_client.py` (`LoginRequiredError`, `FailedPayload`).
//!
//! Two channels, exactly like the reference:
//!
//! * **Errors** (`Err`) — conditions the caller must act on: a login that
//!   expired mid-session ([`LoginRequiredError`], the high layers' re-login
//!   trigger), an invalid request method, a sign-engine input bug, or a page
//!   bridge transport failure. Everything else — network failures, HTTP
//!   failures, non-JSON bodies — is **swallowed** into the empty payload
//!   after the retry schedule (the Python contract dozens of callers depend
//!   on: “failed ⇒ `{}`”).
//! * **Failure metadata** ([`FailedPayload`]) — carried *on* the payload of
//!   a deterministically-rejected request (Argus 403): the empty-payload
//!   contract holds, and callers that care (`get_video_detail`'s
//!   `websign_rejected` accounting, pagination walks) read the
//!   classification without an exception. The reference models this as a
//!   `dict` subclass whose `kind` is always `REJECTED` (its `BRIDGE_ERROR`
//!   kind is defined but never constructed there either); this port keeps
//!   the same single-kind shape.
//!
//! # Log discipline
//!
//! No variant renders a cookie or token: [`LoginRequiredError`] carries the
//! platform's `status_msg` (its own text), and [`FailedPayload::detail`]
//! carries the server's 80-char error-body prefix (platform text, not
//! client secrets). Transport errors log through [`safe_error_text`]: the
//! full one-line error text with every URL query redacted — the same
//! discipline the reference's `_safe_error_text` applies.

use crate::sign::error::SignError;

/// Douyin rejected a request because the session is not logged in.
///
/// Signalled by `status_code == 2483` (or a `status_msg` asking to log in);
/// higher layers catch this to trigger an interactive re-login + retry —
/// the reference's `LoginRequiredError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("login required (status_code={status_code}) at {path}: {status_msg}")]
pub struct LoginRequiredError {
    /// The platform's `status_code` (`2483`, or `0` for the page-bridge
    /// not-logged-in signal).
    pub status_code: i64,
    /// The platform's `status_msg` (platform text; carries no secret).
    pub status_msg: String,
    /// The API path the rejection came from.
    pub path: String,
}

/// The machine-readable classification of a deterministically-rejected
/// request — the reference's `FailedPayload` attributes.
///
/// A payload carrying one is still **empty** (`is_empty()` holds): the
/// classification explains *why* the request failed without breaking the
/// “failed ⇒ `{}`” contract.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FailedPayload {
    /// The HTTP status of the rejection (403 — Argus).
    pub status: u16,
    /// The error body's 80-char prefix (platform text, e.g. `Blocked by
    /// ArgusSecurityPlugin …`).
    pub detail: String,
    /// The request went out with a pure-Rust websign and was still rejected
    /// **without** the missing-UIFID marker: the platform no longer accepts
    /// this signature — retrying or re-logging in will not help.
    pub websign_rejected: bool,
    /// The gated endpoint needed a signature but the cookies carry no
    /// usable UIFID (absent, or the platform answered `Uifid Not Found`):
    /// re-logging in yields one. Direct rejections with both flags false
    /// mean an unsigned endpoint hit the gate.
    pub uifid_missing: bool,
    /// The rejection was observed on the page-bridge channel (the page SDK
    /// was in the loop), not on a direct connection.
    pub via_bridge: bool,
}

/// Errors the API client can raise — the conditions callers must act on.
///
/// Every other failure mode is swallowed into the empty payload after the
/// retry schedule (see the module docs).
#[derive(Debug, thiserror::Error)]
pub enum ApiClientError {
    /// The session is not logged in — re-login and retry.
    #[error(transparent)]
    LoginRequired(#[from] LoginRequiredError),

    /// The sign engine rejected an input (a caller bug — e.g. a user agent
    /// above U+00FF, where the reference raises too). In the reference the
    /// same condition raises out of `build_signed_path` before any request
    /// is sent.
    #[error(transparent)]
    Sign(#[from] SignError),

    /// The requested HTTP method is neither GET nor POST (the reference
    /// raises `ValueError` in `_request_json`).
    #[error("unsupported request method: {method}")]
    UnsupportedMethod {
        /// The method string that was passed.
        method: String,
    },

    /// A page-bridge transport failure (TIMEOUT / PAGE_LOAD_FAILED / …) —
    /// the reference propagates the bridge's exception (its
    /// `page_bridge_code` rides along).
    #[error("page bridge failed: {code}")]
    Bridge {
        /// The bridge's error code (`page_bridge_code`), e.g. `TIMEOUT`.
        code: String,
    },

    /// The HTTP client could not be built (an unusable proxy URL). The
    /// reference would fail per request instead; failing loudly at
    /// construction is the Rust equivalent callers branch on.
    #[error("failed to build the HTTP client: {reason}")]
    ClientBuild {
        /// What the builder rejected.
        reason: String,
    },
}

// ---------------------------------------------------------------------------
// Log-hygiene helper
// ---------------------------------------------------------------------------

/// The reference's `_safe_error_text`: one line, URL queries redacted,
/// capped at 500 chars — for texts that can carry full request URLs (their
/// queries hold tokens).
pub fn safe_error_text(text: &str) -> String {
    let raw: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    redact_queries(&raw).chars().take(500).collect()
}

/// Replaces `https?://…?…` query parts with `?[redacted-query]` (the
/// reference regex `r"(https?://[^?\s]+)\?\S+"`, hand-rolled — the crate
/// carries no regex dependency).
fn redact_queries(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find("http://").or_else(|| rest.find("https://")) {
        let (before, after) = rest.split_at(position);
        out.push_str(before);
        let Some(query_at) = after.find('?') else {
            out.push_str(after);
            return out;
        };
        let boundary = after[query_at + 1..]
            .find(char::is_whitespace)
            .map(|offset| query_at + 1 + offset)
            .unwrap_or(after.len());
        out.push_str(&after[..query_at]);
        out.push_str("?[redacted-query]");
        out.push_str(after[boundary..].chars().next().map_or("", |_| " "));
        rest = &after[boundary..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_error_text_redacts_queries_and_caps_length() {
        let text = safe_error_text(
            "connection failed to https://www.douyin.com/x?msToken=SECRETTOKEN&aid=1 while retrying",
        );
        assert!(text.contains("?[redacted-query]"), "got {text}");
        assert!(!text.contains("SECRETTOKEN"), "tokens never log: {text}");
        let long = "x".repeat(900);
        assert_eq!(safe_error_text(&long).chars().count(), 500);
    }

    /// A transport error's Display embeds the full signed URL (reqwest:
    /// `error sending request for url (…?msToken=…&a_bogus=…)`). The whole
    /// query — msToken, a_bogus, everything — must drop out of the log
    /// line, while the surrounding failure text survives.
    #[test]
    fn safe_error_text_strips_signed_url_queries_from_transport_errors() {
        let text = safe_error_text(
            "error sending request for url (https://www.douyin.com/aweme/v1/web/aweme/detail/?msToken=xxx&a_bogus=yyy&X-Bogus=zzz): connection reset",
        );
        assert!(text.contains("?[redacted-query]"), "got {text}");
        assert!(!text.contains("msToken=xxx"), "msToken never logs: {text}");
        assert!(!text.contains("a_bogus=yyy"), "a_bogus never logs: {text}");
        assert!(!text.contains("xxx"), "query values never log: {text}");
        assert!(
            text.contains("error sending request for url"),
            "kept the failure prefix: {text}"
        );
        assert!(
            text.contains("connection reset"),
            "kept the failure suffix: {text}"
        );
    }
}
