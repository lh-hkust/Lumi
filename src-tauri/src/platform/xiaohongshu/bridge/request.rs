//! The page-bridge request face (design §4.2 P3/P4/P6/P8).
//!
//! Xiaohongshu's bridge request shape differs from douyin's in three
//! ways (design §4.2 table):
//!
//! - **P3 — JSON POST body, no form family**: both `feed` and
//!   `user_posted` are JSON POST; the request carries a `body:
//!   Option<String>` (the JSON text) instead of douyin's flat form pairs.
//! - **P6 — no SDK params to strip**: the wall lane sends no signature
//!   parameters (`meta.rs:107-108` "Deliberately absent: the x-s/x-t"),
//!   so there is nothing to strip at construction. The defensive boundary
//!   stays: the request only carries the unsigned reference grammar, and
//!   a future mis-step adding signature params would be caught by the
//!   whitelist + size validation.
//! - **P4 — 2-path whitelist, no trailing slash**: the match semantics
//!   are "equals or segment-boundary extension" (not douyin's prefix
//!   with trailing slash).
//!
//! Zero I/O discipline: no tauri/wry types, no ports, no tasks — pure
//! data and pure functions.

use serde::{Deserialize, Serialize};

use super::error::BridgeError;

// ---------------------------------------------------------------------------
// Method
// ---------------------------------------------------------------------------

/// The wire method the Xiaohongshu protocol carries (P3: both endpoints
/// are JSON POST — no GET family exists on this bridge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum BridgeMethod {
    /// A JSON POST (the feed and user_posted endpoints alike).
    Post,
}

// ---------------------------------------------------------------------------
// The request
// ---------------------------------------------------------------------------

/// The serialized-size cap of one bridge request (P8, design §4.2: 64 KiB
/// — the same budget douyin's bridge uses; the feed JSON body is ~hundreds
/// of bytes, so this is a generous safety margin).
pub const REQUEST_BODY_CAP: usize = 64 * 1024;

/// One page-bridge request (P3, design §4.2): the relative endpoint path,
/// the method (always POST), an optional query string, and an optional
/// JSON body. The serde shape is
/// `{"path":"…","method":"POST","query":"…","body":"…"}`.
///
/// Construction ([`BridgeRequest::new`]) does **no strip** (P6's
/// difference — there are no SDK-managed params on this chain);
/// [`BridgeRequest::validate`] enforces the whitelist (P4) and the size
/// cap (P8) before any dispatch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRequest {
    /// The `/api/sns/web/v1/*` relative endpoint path (no trailing slash;
    /// `super::is_whitelisted` matches it with segment-boundary semantics).
    pub path: String,
    /// The method — always `POST` on this bridge.
    pub method: BridgeMethod,
    /// The raw query string (e.g. `"num=30&cursor=&user_id=…"`), or empty
    /// for the feed endpoint which carries no query.
    pub query: String,
    /// The JSON body text (e.g. `{"source_note_id":"…",…}`), or `None`
    /// for the listing endpoint which carries its parameters in the query.
    pub body: Option<String>,
}

impl BridgeRequest {
    /// Constructs the request. No SDK-param stripping (P6 difference:
    /// Xiaohongshu's unsigned chain carries no signature parameters, so
    /// there is nothing to strip — the defensive boundary is the
    /// whitelist + size validation alone).
    pub fn new(path: impl Into<String>, query: impl Into<String>, body: Option<String>) -> Self {
        Self {
            path: path.into(),
            method: BridgeMethod::Post,
            query: query.into(),
            body,
        }
    }

    /// The protocol validations, in boundary order:
    ///
    /// 1. **P4** — the path must be inside the 2-path whitelist; the
    ///    whitelist is the router's hard boundary.
    /// 2. **P8** — the serde-serialized request must fit the 64 KiB cap.
    pub fn validate(&self) -> Result<(), BridgeError> {
        if !super::is_whitelisted(&self.path) {
            return Err(BridgeError::NotWhitelisted);
        }
        let size = serde_json::to_string(self)
            .map(|body| body.len())
            .unwrap_or(usize::MAX);
        if size > REQUEST_BODY_CAP {
            return Err(BridgeError::RequestTooLarge);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The request's serde wire shape roundtrips losslessly.
    #[test]
    fn bridge_request_wire_shape_roundtrips() {
        let request = BridgeRequest::new(
            "/api/sns/web/v1/feed",
            "",
            Some(r#"{"source_note_id":"65711e54000000000b01d3c3"}"#.to_owned()),
        );
        let wire = serde_json::to_string(&request).expect("serializes");
        let back: BridgeRequest = serde_json::from_str(&wire).expect("parses back");
        assert_eq!(back, request);
        assert_eq!(
            wire,
            r#"{"path":"/api/sns/web/v1/feed","method":"POST","query":"","body":"{\"source_note_id\":\"65711e54000000000b01d3c3\"}"}"#
        );
    }

    /// The listing request shape: query carries the parameters, body is
    /// `None`.
    #[test]
    fn listing_request_carries_query_no_body() {
        let request = BridgeRequest::new(
            "/api/sns/web/v1/user_posted",
            "num=30&cursor=&user_id=5ff0e6410000000001008400&image_formats=jpg,webp,avif",
            None,
        );
        assert_eq!(request.method, BridgeMethod::Post);
        assert_eq!(request.body, None);
        assert!(request.query.contains("user_id=5ff0e6410000000001008400"));
    }

    /// Validation: the whitelist boundary first, then the size cap.
    #[test]
    fn validate_enforces_whitelist_then_size_cap() {
        let whitelisted = BridgeRequest::new(
            "/api/sns/web/v1/feed",
            "",
            Some(r#"{"source_note_id":"abc"}"#.to_owned()),
        );
        assert_eq!(whitelisted.validate(), Ok(()));

        // Outside the whitelist.
        let outside = BridgeRequest::new(
            "/api/sns/web/v1/search_notes",
            "",
            Some(r#"{"q":"test"}"#.to_owned()),
        );
        assert_eq!(outside.validate(), Err(BridgeError::NotWhitelisted));

        // The size cap: pad the body so the serialized request measures
        // exactly REQUEST_BODY_CAP, then one byte more.
        let request_for = |pad: usize| {
            let pad_body = "x".repeat(pad);
            BridgeRequest::new(
                "/api/sns/web/v1/feed",
                "",
                Some(format!(r#"{{"pad":"{pad_body}"}}"#)),
            )
        };
        let measured = serde_json::to_string(&request_for(0))
            .expect("serializes")
            .len();
        let at_cap = request_for(REQUEST_BODY_CAP - measured);
        assert_eq!(
            serde_json::to_string(&at_cap).expect("serializes").len(),
            REQUEST_BODY_CAP
        );
        assert_eq!(at_cap.validate(), Ok(()), "exactly at the cap passes");
        let over_cap = request_for(REQUEST_BODY_CAP - measured + 1);
        assert_eq!(
            over_cap.validate(),
            Err(BridgeError::RequestTooLarge),
            "one byte over the cap refuses"
        );

        // A non-whitelisted AND oversized request names the whitelist
        // first.
        let both = BridgeRequest::new(
            "/api/sns/web/v1/search_notes",
            "",
            Some(format!(r#"{{"pad":"{}"}}"#, "x".repeat(REQUEST_BODY_CAP))),
        );
        assert_eq!(both.validate(), Err(BridgeError::NotWhitelisted));
    }
}
