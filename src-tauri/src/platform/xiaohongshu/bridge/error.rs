//! The page-bridge error state machine (design §4.2 P9/P10/P12, adapted
//! for Xiaohongshu — §4.2's seven-state改造: `NotLoggedIn` removed, two
//! Xiaohongshu-specific states added).
//!
//! Seven states, two families:
//!
//! - **Request outcomes the caller must surface** — mapped to
//!   [`AdapterError`] ([`BridgeError::adapter_error`]):
//!   [`BadResponse`] → `SignFailure` (P12: a body that is not a JSON
//!   object), [`SignatureRejected`] → `SignFailure` terminal (§4.7: a
//!   406 carrying a page signature — the strongest signature was still
//!   rejected, no retry), [`SignatureFnMissing`] → `SignFailure` (§4.4:
//!   the signature function was not found — the bridge cools, the wall
//!   lane answers).
//! - **Bridge-side unavailable/refused signals** — never surfaced as a
//!   terminal adapter error. The caller walks the wall lane instead
//!   ([`BridgeError::degrades_to_wall`]): page-load failure (X4),
//!   timeout (X5), gone renderer (X5), path outside the whitelist (X3),
//!   and request over the 64 KiB cap (P8's refusal).
//!
//! **`NotLoggedIn` does not exist on this bridge** (design §4.5): there
//! is no Xiaohongshu login face — the bridge serves anonymous requests
//! only, and a sessioned request never bridges (X2). A 200 body that
//! looks like a login gate is `SignFailure` (X7), never `LoginExpired`
//! (no re-login face to point the user at).
//!
//! **`SignatureRejected`** (§4.7): a 406 answer on a page-signed request
//! is terminal — the page signature is the strongest signing available,
//! so retrying is meaningless. This mirrors douyin's Argus 403/429
//! terminal logic but with Xiaohongshu's 406 as the signature-gate
//! answer.

use crate::platform::contract::AdapterError;
use crate::platform::xiaohongshu::PLATFORM;

/// One page-bridge failure state (P9's state machine, adapted). Unit-shaped:
/// the log-side `Display` lines carry the state names; no payload crosses
/// the boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    /// The hidden window's page failed to load (P9's `PAGE_LOAD_FAILED`)
    /// — degrade to the wall lane (X4).
    #[error("the bridge window's page failed to load (PAGE_LOAD_FAILED)")]
    PageLoadFailed,
    /// The bridge request timed out (P9's `TIMEOUT`) — degrade to the
    /// wall lane (X5).
    #[error("the bridge request timed out (TIMEOUT)")]
    Timeout,
    /// The bridge window is gone or closing (P9's `RENDERER_GONE`):
    /// in-flight and queued requests fail immediately (X5).
    #[error("the bridge window is gone (RENDERER_GONE)")]
    RendererGone,
    /// The request path is outside the 2-path whitelist (P4) — the
    /// router's hard boundary; never bridged (X3).
    #[error("the request path is outside the bridge whitelist")]
    NotWhitelisted,
    /// The serialized request exceeds the 64 KiB cap (P8) — refused at
    /// the bridge; the request walks the wall lane.
    #[error("the serialized bridge request exceeds the 64 KiB cap")]
    RequestTooLarge,
    /// The bridge answered a body that is not a JSON object (P12 — a
    /// challenge page, HTML, a bare literal): `SignFailure` terminal.
    #[error("the bridge answered a body that is not a JSON object")]
    BadResponse,
    /// The page signature function was not found (§4.4 — the JS function
    /// `_webmsxyw` was not present at dispatch time or within the
    /// readiness budget): `SignFailure`, the bridge cools. Never retried
    /// (the function being absent is not a transient condition).
    #[error("the page signature function was not found (SIGN_FN_MISSING)")]
    SignatureFnMissing,
    /// The page-signed request was still rejected (§4.7 — a 406 answer
    /// carrying the page signature): terminal `SignFailure`, no retry
    /// (the page signature is the strongest signing available).
    #[error("the page-signed request was still rejected (SIGNATURE_REJECTED)")]
    SignatureRejected,
}

impl BridgeError {
    /// Every state, in declaration order. The classification tables are
    /// tested by iterating this list, so a new state without a table row
    /// fails the table-driven suite.
    pub const ALL: [BridgeError; 8] = [
        BridgeError::PageLoadFailed,
        BridgeError::Timeout,
        BridgeError::RendererGone,
        BridgeError::NotWhitelisted,
        BridgeError::RequestTooLarge,
        BridgeError::BadResponse,
        BridgeError::SignatureFnMissing,
        BridgeError::SignatureRejected,
    ];

    /// The anti-corruption translation (P9/P10/P12, adapted), total over
    /// the eight states:
    ///
    /// | state | translation |
    /// |---|---|
    /// | `BadResponse` | `Some(AdapterError::SignFailure)` — the retryable bucket |
    /// | `SignatureFnMissing` | `Some(AdapterError::SignFailure)` — detail names the missing function |
    /// | `SignatureRejected` | `Some(AdapterError::SignFailure)` — terminal, detail names the rejection |
    /// | the other five | `None` — not adapter errors; the caller degrades to the wall lane |
    ///
    /// **No `LoginExpired`** on this bridge (design §4.5/X7): there is no
    /// Xiaohongshu login face, so a login-gate body is `SignFailure`,
    /// never `LoginExpired`.
    pub fn adapter_error(&self) -> Option<AdapterError> {
        match self {
            BridgeError::BadResponse => Some(AdapterError::SignFailure {
                platform: PLATFORM,
                detail: "the page-bridge answered a body that is not a JSON object".to_owned(),
            }),
            BridgeError::SignatureFnMissing => Some(AdapterError::SignFailure {
                platform: PLATFORM,
                detail: "the page signature function was not found in the bridge window".to_owned(),
            }),
            BridgeError::SignatureRejected => Some(AdapterError::SignFailure {
                platform: PLATFORM,
                detail: "the page-signed request was still rejected by the x-s/x-t signature wall"
                    .to_owned(),
            }),
            BridgeError::PageLoadFailed
            | BridgeError::Timeout
            | BridgeError::RendererGone
            | BridgeError::NotWhitelisted
            | BridgeError::RequestTooLarge => None,
        }
    }

    /// The degrade signal (§4.6's matrix rows X3/X4/X5 + P8's refusal):
    /// whether the caller walks the whole request down the wall lane —
    /// the current unsigned chain, byte-identical — instead of surfacing
    /// a terminal error. The three answer states (`BadResponse`,
    /// `SignatureFnMissing`, `SignatureRejected`) are **answers** about
    /// the request, not bridge availability, so they never degrade; the
    /// other five are availability/refusal states and always do.
    pub fn degrades_to_wall(&self) -> bool {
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

    /// The mapping table: every state's adapter translation.
    #[test]
    fn adapter_error_mapping_table() {
        for error in BridgeError::ALL {
            let mapped = error.adapter_error();
            match error {
                BridgeError::BadResponse => assert!(
                    matches!(mapped, Some(AdapterError::SignFailure { platform, .. })
                        if platform == PLATFORM),
                    "BadResponse must be SignFailure (P12), got {mapped:?}"
                ),
                BridgeError::SignatureFnMissing => assert!(
                    matches!(mapped, Some(AdapterError::SignFailure { platform, .. })
                        if platform == PLATFORM),
                    "SignatureFnMissing must be SignFailure, got {mapped:?}"
                ),
                BridgeError::SignatureRejected => assert!(
                    matches!(mapped, Some(AdapterError::SignFailure { platform, .. })
                        if platform == PLATFORM),
                    "SignatureRejected must be SignFailure terminal, got {mapped:?}"
                ),
                BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge => {
                    assert!(mapped.is_none(), "{error:?} must not map, got {mapped:?}")
                }
            }
        }
    }

    /// The degrade table: the five availability/refusal states degrade to
    /// the wall lane; the three answer states never do.
    #[test]
    fn degrade_table() {
        for error in BridgeError::ALL {
            let degrades = error.degrades_to_wall();
            match error {
                BridgeError::BadResponse
                | BridgeError::SignatureFnMissing
                | BridgeError::SignatureRejected => {
                    assert!(!degrades, "{error:?} is an answer, never a degrade");
                }
                BridgeError::PageLoadFailed
                | BridgeError::Timeout
                | BridgeError::RendererGone
                | BridgeError::NotWhitelisted
                | BridgeError::RequestTooLarge => {
                    assert!(degrades, "{error:?} must degrade to the wall lane");
                }
            }
        }
        // Exactly one of the two dispositions holds per state.
        for error in BridgeError::ALL {
            assert_ne!(
                error.adapter_error().is_some(),
                error.degrades_to_wall(),
                "{error:?} must be either an adapter answer or a degrade, never both or neither"
            );
        }
    }

    /// No `LoginExpired` ever surfaces on this bridge (design §4.5/X7):
    /// there is no Xiaohongshu login face.
    #[test]
    fn no_login_expired_ever_surfaces() {
        for error in BridgeError::ALL {
            if let Some(adapter) = error.adapter_error() {
                assert!(
                    !matches!(adapter, AdapterError::LoginExpired { .. }),
                    "{error:?} must never surface LoginExpired — no Xiaohongshu login face exists"
                );
            }
        }
    }
}
