//! The TokenSource seam (T 5.6, design §3.3) — the one place the WeChat
//! Channels adapter learns *where* a `generalToken` comes from, so the
//! metadata chain downstream never knows.
//!
//! # Why a seam, and why it ships empty
//!
//! The finder-preview face's admission credential is
//! `baseReq.generalToken` — **not** a Cookie (the reference family sends no
//! Cookie to `channels.weixin.qq.com` at all). Where that token comes from
//! is the one thing no reference pins:
//!
//! | Lane | What it would do | Status |
//! |---|---|---|
//! | A (primary) | an account login flow (the Tauri WebView precedent) establishing a `channels.weixin.qq.com` session, then exchanging it for a `generalToken` over a documented endpoint | the exchange endpoint is pinned by no reference (**ASSUMPTION-01**) — L5 decides it |
//! | B (fallback) | the hidden bridge-window precedent (T U.19): a local window loading the logged-in preview page, whose own JS completes the exchange | a PoC the user must invest in — its own task |
//!
//! **This milestone implements neither lane** (task card 红线 4 / 停线触发器
//! 4). The port below is the seam both would plug into; the production
//! adapter constructs [`NoLaneTokenSource`], whose answer is an explicit
//! [`TokenError::NoLane`] → [`AdapterError::LoginExpired`] **before any
//! HTTP request leaves the adapter**. It never falls back to an anonymous
//! request: an anonymous `generalToken: ""` face is the platform's
//! degraded author-card answer, which is a gate signal, not a work — a
//! silent anonymous request would turn a login refusal into a retry loop of
//! useless answers.
//!
//! # The credential never renders
//!
//! [`GeneralToken`] has a redacted `Debug` and no `Display` — the
//! `AdapterSession` / `AuditPayload` discipline (`contract.rs`), so no
//! accidental plaintext can reach a log sink through this type
//! (AGENTS.md red line; the `redact` filter stays the second line of
//! defense). `expose` is the request-building door and is `pub(crate)`.
//!
//! # The contract stays untouched
//!
//! The seam is **internalized**: [`AdapterSession`] keeps its Cookie-header
//! shape (the engine supplies it per call, UL #4), and the port simply
//! takes the session the engine handed the adapter. Evolving the contract
//! (a token slot on `AdapterSession`, a `media_stream_transform` method)
//! is an architecture-level change that needs the user's sign-off — never
//! this module's call (design §11 decision 2).

use std::fmt;

use async_trait::async_trait;

use super::PLATFORM;
use crate::platform::contract::{AdapterError, AdapterSession};

/// A `generalToken` — the finder-preview face's admission credential
/// (design §3.3).
///
/// Redacted rendering by construction (module doc): `Debug` prints a
/// marker and there is no `Display`, so a token cannot leak into a log line
/// through this type.
#[derive(Clone)]
pub struct GeneralToken(String);

impl GeneralToken {
    /// Wraps a raw `generalToken` value.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The raw token — for building the `baseReq.generalToken` request
    /// field only, never for logging.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

// Red line: the credential must not render.
impl fmt::Debug for GeneralToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GeneralToken([redacted])")
    }
}

/// Why a [`TokenSource`] could not produce a token.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// No lane is implemented (this milestone's production answer): the
    /// request face has no credential source yet, so it refuses up front
    /// instead of asking the platform anonymously.
    #[error("no generalToken lane is implemented for WeChat Channels")]
    NoLane,
    /// A lane exists but refused this session (an expired or missing
    /// platform session) — the ERR-04 family, never retried.
    #[error("the generalToken lane rejected the session: {detail}")]
    Rejected {
        /// Log-side technical detail; never shown to users, never a
        /// credential.
        detail: String,
    },
    /// A lane's own transport failed (a future lane's exchange call) —
    /// the ERR-01 retryable family.
    #[error("the generalToken lane was unavailable: {detail}")]
    Unavailable {
        /// Log-side technical detail; never shown to users, never a
        /// credential.
        detail: String,
    },
}

/// The TokenSource port (design §3.3): input is the session the engine
/// supplied per call (UL #4 — `Option` because the engine hands the
/// adapter exactly what the task has), output is a [`GeneralToken`].
#[async_trait]
pub trait TokenSource: Send + Sync {
    /// Produces the `generalToken` for this call.
    async fn general_token(
        &self,
        session: Option<&AdapterSession>,
    ) -> Result<GeneralToken, TokenError>;
}

/// The production source of this milestone: **no lane**.
///
/// It never touches the network and never answers anonymously — every call
/// is [`TokenError::NoLane`], which the adapter translates into
/// [`AdapterError::LoginExpired`] before a single HTTP request is built
/// (the acceptance scenario `no_lane_refuses_without_touching_the_network`
/// pins the zero-request wire assertion).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLaneTokenSource;

#[async_trait]
impl TokenSource for NoLaneTokenSource {
    async fn general_token(
        &self,
        session: Option<&AdapterSession>,
    ) -> Result<GeneralToken, TokenError> {
        // The session is the lane's input when one exists; with no lane
        // there is nothing to read from it — and it must never be rendered
        // or logged here.
        let _ = session;
        Err(TokenError::NoLane)
    }
}

/// The two candidate lanes, as **port vocabulary only** — no
/// implementation of either ships in this milestone (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenLane {
    /// Lane A: the account login flow (Tauri WebView precedent) plus a
    /// documented session→token exchange endpoint (ASSUMPTION-01).
    AccountLoginFlow,
    /// Lane B: the hidden bridge window (T U.19 precedent) whose page JS
    /// completes the exchange.
    BridgeWindow,
}

/// Translates a lane failure into the standard contract error
/// (防腐层: no lane-specific error crosses the adapter boundary).
pub(crate) fn into_adapter_error(error: TokenError) -> AdapterError {
    match error {
        // The gate's honest answer: no credential source exists yet, so
        // the run stops and asks for a re-login (ERR-04). Never an
        // anonymous request.
        TokenError::NoLane | TokenError::Rejected { .. } => {
            AdapterError::LoginExpired { platform: PLATFORM }
        }
        TokenError::Unavailable { detail } => AdapterError::Network {
            platform: PLATFORM,
            detail,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_no_lane_source_always_refuses() {
        let source = NoLaneTokenSource;
        let error = source
            .general_token(None)
            .await
            .expect_err("no lane, no token");
        assert!(matches!(error, TokenError::NoLane));

        let session = AdapterSession::new("synthetic-session-cookie".to_owned());
        let error = source
            .general_token(Some(&session))
            .await
            .expect_err("no lane, no token — even with a session");
        assert!(matches!(error, TokenError::NoLane));
    }

    /// The credential cannot leak through formatting (AGENTS.md red line).
    #[test]
    fn a_token_renders_redacted_only() {
        let token = GeneralToken::new("synthetic-general-token-0001");
        let rendered = format!("{token:?}");
        assert_eq!(rendered, "GeneralToken([redacted])");
        assert!(!rendered.contains("synthetic-general-token-0001"));
    }

    #[test]
    fn lane_failures_translate_to_standard_errors() {
        assert!(matches!(
            into_adapter_error(TokenError::NoLane),
            AdapterError::LoginExpired { .. }
        ));
        assert!(matches!(
            into_adapter_error(TokenError::Rejected {
                detail: "expired".to_owned()
            }),
            AdapterError::LoginExpired { .. }
        ));
        let unavailable = into_adapter_error(TokenError::Unavailable {
            detail: "the exchange endpoint refused".to_owned(),
        });
        assert!(matches!(unavailable, AdapterError::Network { .. }));
        assert!(unavailable.is_retryable(), "ERR-01: transport retries");
    }
}
