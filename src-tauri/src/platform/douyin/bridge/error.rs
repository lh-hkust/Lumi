//! The page-bridge error state machine (design §1 P9/P10/P12; EC §D/§E).
//!
//! Seven states, two families:
//!
//! - **Request outcomes the caller must surface** — mapped to the
//!   anti-corruption layer's [`AdapterError`]
//!   ([`BridgeError::adapter_error`]):
//!   [`NotLoggedIn`] → `LoginExpired` (P10: the same single-source login
//!   classification — `meta::is_login_required` on the delivered body, or
//!   the profile lacking a login-marker cookie — that the direct chain's
//!   2483 rule uses; ERR-04: stop the run, ask for a re-login), and
//!   [`BadResponse`] → `SignFailure` (P12: a body that is not a JSON
//!   object — challenge page, HTML, a bare literal — takes the same exit
//!   the direct chain's non-JSON answer takes, the retryable bucket).
//! - **Bridge-side unavailable/refused signals** — never surfaced as a
//!   terminal adapter error. The caller (the T U.18b router seam) walks
//!   the whole request down the direct chain instead
//!   ([`BridgeError::degrades_to_direct`]): the window's page-load
//!   failure (D5), a timeout or a gone renderer (D6), a path outside the
//!   whitelist (D4 — the router's hard boundary; a request reaching the
//!   bridge with one is a routing bug, and refusing it is the safe side),
//!   and a request over the 64 KiB cap (P8's refusal).
//!
//! The Douzy engine-side states (`NOT_LOGGED_IN / PAGE_LOAD_FAILED /
//! TIMEOUT / RENDERER_GONE`, EC §D) carry over verbatim; the three added
//! states are this port's own protocol guards (P4's whitelist, P8's cap,
//! P12's body gate).

use crate::platform::contract::AdapterError;
use crate::platform::douyin::PLATFORM;

/// One page-bridge failure state (P9's state machine + this port's three
/// protocol refusals). Unit-shaped: the log-side `Display` lines carry the
/// state names; no payload crosses the boundary — the caller that observed
/// the failure knows its context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    /// The login partition has no session (P10's `NOT_LOGGED_IN`): the
    /// bridge window's page fetch answered a login-required body (the
    /// shared `meta::is_login_required` classifier) or the profile lacks a
    /// login-marker cookie. Maps to `AdapterError::LoginExpired` (ERR-04).
    #[error("the bridge partition has no login session (NOT_LOGGED_IN)")]
    NotLoggedIn,
    /// The hidden window's page failed to load (P9's `PAGE_LOAD_FAILED`) —
    /// degrade to the direct chain (D5).
    #[error("the bridge window's page failed to load (PAGE_LOAD_FAILED)")]
    PageLoadFailed,
    /// The bridge request timed out (P9's `TIMEOUT`) — degrade to the
    /// direct chain (D6: the in-flight request fails once, then the whole
    /// request walks the direct chain again).
    #[error("the bridge request timed out (TIMEOUT)")]
    Timeout,
    /// The bridge window is gone or closing (P9's `RENDERER_GONE` — the
    /// reference's "connection dropped → queued requests skip" semantics):
    /// in-flight and queued requests fail immediately (D6), never retried
    /// inside the bridge.
    #[error("the bridge window is gone (RENDERER_GONE)")]
    RendererGone,
    /// The request path is outside the 14-path whitelist (P4) — the
    /// router's hard boundary; never bridged (D4).
    #[error("the request path is outside the bridge whitelist")]
    NotWhitelisted,
    /// The serialized request exceeds the 64 KiB cap (P8) — refused at the
    /// bridge; the request walks the direct chain.
    #[error("the serialized bridge request exceeds the 64 KiB cap")]
    RequestTooLarge,
    /// The bridge answered a body that is not a JSON object (P12 — a
    /// challenge page, HTML, a bare literal): the same exit the direct
    /// chain's non-JSON answer takes.
    #[error("the bridge answered a body that is not a JSON object")]
    BadResponse,
}

impl BridgeError {
    /// Every state, in declaration order. The classification tables below
    /// are tested by iterating this list, so a new state without a table
    /// row fails the table-driven suite.
    pub const ALL: [BridgeError; 7] = [
        BridgeError::NotLoggedIn,
        BridgeError::PageLoadFailed,
        BridgeError::Timeout,
        BridgeError::RendererGone,
        BridgeError::NotWhitelisted,
        BridgeError::RequestTooLarge,
        BridgeError::BadResponse,
    ];

    /// The anti-corruption translation (P9/P10/P12), total over the seven
    /// states:
    ///
    /// | state | translation |
    /// |---|---|
    /// | `NotLoggedIn` | `Some(AdapterError::LoginExpired)` — ERR-04: stop the run, ask for a re-login; never silently retried |
    /// | `BadResponse` | `Some(AdapterError::SignFailure)` — the retryable bucket, the direct chain's non-JSON exit |
    /// | the other five | `None` — not adapter errors; the caller degrades to the direct chain ([`degrades_to_direct`](Self::degrades_to_direct)) |
    pub fn adapter_error(&self) -> Option<AdapterError> {
        match self {
            BridgeError::NotLoggedIn => Some(AdapterError::LoginExpired { platform: PLATFORM }),
            BridgeError::BadResponse => Some(AdapterError::SignFailure {
                platform: PLATFORM,
                detail: "the page-bridge answered a body that is not a JSON object".to_owned(),
            }),
            BridgeError::PageLoadFailed
            | BridgeError::Timeout
            | BridgeError::RendererGone
            | BridgeError::NotWhitelisted
            | BridgeError::RequestTooLarge => None,
        }
    }

    /// The degrade signal (§4.3's matrix rows D4/D5/D6 + P8's refusal):
    /// whether the caller walks the whole request down the direct chain —
    /// the current signed chain, byte-identical — instead of surfacing a
    /// terminal error. `NotLoggedIn` and `BadResponse` are **answers**
    /// about the request (login lost / unusable body), not bridge
    /// availability, so they never degrade; the other five are
    /// availability/refusal states and always do.
    pub fn degrades_to_direct(&self) -> bool {
        matches!(
            self,
            BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U18A-A4 (mapping table): every state's adapter translation —
    /// NotLoggedIn → LoginExpired, BadResponse → SignFailure, the other
    /// five → None. Every arm is spelled out, so adding a state breaks
    /// the compile until the table grows.
    #[test]
    fn adapter_error_mapping_table() {
        for error in BridgeError::ALL {
            let mapped = error.adapter_error();
            match error {
                BridgeError::NotLoggedIn => assert!(
                    matches!(mapped, Some(AdapterError::LoginExpired { platform })
                        if platform == PLATFORM),
                    "NotLoggedIn must be LoginExpired (P10/ERR-04), got {mapped:?}"
                ),
                BridgeError::BadResponse => assert!(
                    matches!(mapped, Some(AdapterError::SignFailure { platform, .. })
                        if platform == PLATFORM),
                    "BadResponse must be SignFailure (P12's retryable bucket), got {mapped:?}"
                ),
                BridgeError::PageLoadFailed => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
                BridgeError::Timeout => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
                BridgeError::RendererGone => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
                BridgeError::NotWhitelisted => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
                BridgeError::RequestTooLarge => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
            }
        }
    }

    /// U18A-A4/A5 (degrade table): the five availability/refusal states
    /// degrade to the direct chain; the two answer states never do.
    #[test]
    fn degrade_table() {
        for error in BridgeError::ALL {
            let degrades = error.degrades_to_direct();
            match error {
                BridgeError::NotLoggedIn | BridgeError::BadResponse => {
                    assert!(!degrades, "{error:?} is an answer, never a degrade");
                }
                BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge => {
                    assert!(degrades, "{error:?} must degrade to the direct chain");
                }
            }
        }
        // Exactly one of the two dispositions holds per state (the tables
        // partition the state space with no gap and no overlap).
        for error in BridgeError::ALL {
            assert_ne!(
                error.adapter_error().is_some(),
                error.degrades_to_direct(),
                "{error:?} must be either an adapter answer or a degrade, never both or neither"
            );
        }
    }
}
