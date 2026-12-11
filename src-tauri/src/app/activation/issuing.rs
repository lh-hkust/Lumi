//! The issuer side of the activation code — signing and the expiry
//! policy (FR-SH-09 ACT-03).
//!
//! The app never signs at runtime: it only verifies
//! ([`super::code::verify_code`]). This half exists so the wire format
//! has exactly one encoder and one signer, shared by the development
//! issuer tool (`examples/issue_activation.rs`) and the test suites. It
//! is not a key store: the caller supplies the key, and where a private
//! key lives is the issuer tool's concern (`src-tauri/.secrets/`, never
//! git — ACT-05).

use ring::signature::{Ed25519KeyPair, KeyPair};

use super::code::{
    encode, signing_input, ActivationPayload, ActivationScope, PublicKey, SIGNATURE_LEN,
};
use super::fingerprint::Fingerprint;

/// The default validity of a code whose issuer named none: 30 days
/// (ACT-03 — the user's decision for pre-release and beta codes).
pub const DEFAULT_VALIDITY_DAYS: u32 = 30;

/// How an issuer asked for a code's validity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validity {
    /// No validity was named. Pre-release and beta codes default to
    /// [`DEFAULT_VALIDITY_DAYS`]; a stable code is refused.
    Default,
    /// Valid for a number of days from now.
    Days(u32),
    /// Valid until the given Unix second (exclusive).
    Until(u32),
    /// Never expires — always explicit (ACT-03).
    Forever,
}

/// Why an issuance was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueError {
    /// A stable code must name its validity (ACT-03): an offline code
    /// cannot be revoked, so an unnamed validity must never become a
    /// permanent stable code by accident.
    StableNeedsExplicitValidity,
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "a stable-scope activation code must name its validity: \
             pass --days <n>, --expires <YYYY-MM-DD> or --forever",
        )
    }
}

impl std::error::Error for IssueError {}

/// Resolves the expiry a code carries (ACT-03). Pure.
pub fn resolve_expiry(
    scope: ActivationScope,
    validity: Validity,
    now_unix: u64,
) -> Result<Option<u32>, IssueError> {
    match validity {
        Validity::Default if scope == ActivationScope::Stable => {
            Err(IssueError::StableNeedsExplicitValidity)
        }
        Validity::Default => Ok(Some(
            u32::try_from(now_unix.saturating_add(u64::from(DEFAULT_VALIDITY_DAYS) * 86_400))
                .unwrap_or(u32::MAX),
        )),
        Validity::Days(days) => Ok(Some(
            u32::try_from(now_unix.saturating_add(u64::from(days) * 86_400)).unwrap_or(u32::MAX),
        )),
        Validity::Until(until) => Ok(Some(until)),
        Validity::Forever => Ok(None),
    }
}

/// Reads an issuer seed file (ACT-05's `activation-dev.seed` layout):
/// exactly 64 hexadecimal characters, an optional trailing newline, any
/// case. Anything else is refused — a seed file is never guessed at.
pub fn parse_seed(text: &str) -> Result<[u8; 32], String> {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    let digits: String = trimmed.chars().map(|c| c.to_ascii_lowercase()).collect();
    if digits.len() != 64 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(
            "the issuer seed must be exactly 64 hexadecimal characters (optionally followed by a newline)"
                .to_owned(),
        );
    }
    let mut seed = [0u8; 32];
    for (index, slot) in seed.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16)
            .map_err(|error| error.to_string())?;
    }
    Ok(seed)
}

/// An activation-code issuer: one Ed25519 signing key.
pub struct Issuer {
    key_pair: Ed25519KeyPair,
}

impl Issuer {
    /// An issuer from a 32-byte Ed25519 seed.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, ring::error::Unspecified> {
        Ok(Self {
            key_pair: Ed25519KeyPair::from_seed_unchecked(seed)?,
        })
    }

    /// The issuer's public key — the value a verifying build trusts.
    pub fn public_key(&self) -> PublicKey {
        let mut public_key = [0u8; super::code::PUBLIC_KEY_LEN];
        public_key.copy_from_slice(self.key_pair.public_key().as_ref());
        public_key
    }

    /// Issues the activation code for one device fingerprint and scope,
    /// with the given expiry (Unix seconds; `None` never expires).
    pub fn issue(
        &self,
        device: &Fingerprint,
        scope: ActivationScope,
        expires_at: Option<u32>,
    ) -> String {
        let payload = ActivationPayload {
            fingerprint: *device,
            expires_at,
            scope,
        };
        let signature = self.key_pair.sign(&signing_input(&payload));
        let mut detached = [0u8; SIGNATURE_LEN];
        detached.copy_from_slice(signature.as_ref());
        encode(&payload, &detached)
    }

    /// Issues a code under the expiry policy: the refused case is a
    /// stable code with no validity named.
    pub fn issue_with(
        &self,
        device: &Fingerprint,
        scope: ActivationScope,
        validity: Validity,
        now_unix: u64,
    ) -> Result<String, IssueError> {
        let expires_at = resolve_expiry(scope, validity, now_unix)?;
        Ok(self.issue(device, scope, expires_at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::activation::code::{inspect, TrustAnchors, Verdict};

    const SEED: [u8; 32] = [0x42; 32];
    const NOW: u64 = 1_700_000_000;
    const DAY: u64 = 86_400;
    const DEVICE: Fingerprint = [0x21; 16];

    #[test]
    fn an_issued_code_verifies_against_the_issuers_public_key() {
        let issuer = Issuer::from_seed(&SEED).expect("every 32-byte seed is an Ed25519 seed");
        let anchors = TrustAnchors {
            release: None,
            development: issuer.public_key(),
        };
        for scope in [
            ActivationScope::Preview,
            ActivationScope::Beta,
            ActivationScope::Stable,
        ] {
            for expires_at in [None, Some(2_000_000_000)] {
                let code = issuer.issue(&DEVICE, scope, expires_at);
                assert_eq!(
                    inspect(&code, &DEVICE, NOW, &anchors, ActivationScope::Preview),
                    Verdict::Valid(ActivationPayload {
                        fingerprint: DEVICE,
                        expires_at,
                        scope
                    })
                );
            }
        }
    }

    #[test]
    fn the_same_seed_is_the_same_issuer() {
        // Deterministic keys: the tool and the tests can pin a seed and
        // always get the same public key and the same signature.
        let first = Issuer::from_seed(&SEED).expect("the seed is accepted");
        let second = Issuer::from_seed(&SEED).expect("the seed is accepted");
        assert_eq!(first.public_key(), second.public_key());
        assert_eq!(
            first.issue(&DEVICE, ActivationScope::Beta, None),
            second.issue(&DEVICE, ActivationScope::Beta, None)
        );
        assert_ne!(first.public_key(), [0u8; 32]);
    }

    #[test]
    fn unnamed_validity_defaults_to_30_days_below_stable() {
        for scope in [ActivationScope::Preview, ActivationScope::Beta] {
            assert_eq!(
                resolve_expiry(scope, Validity::Default, NOW),
                Ok(Some(u32::try_from(NOW + 30 * DAY).expect("fits u32")))
            );
        }
    }

    #[test]
    fn a_stable_code_refuses_an_unnamed_validity() {
        // ACT-03: only an explicit validity — a term or forever.
        assert_eq!(
            resolve_expiry(ActivationScope::Stable, Validity::Default, NOW),
            Err(IssueError::StableNeedsExplicitValidity)
        );
        assert_eq!(
            resolve_expiry(ActivationScope::Stable, Validity::Forever, NOW),
            Ok(None)
        );
        assert_eq!(
            resolve_expiry(ActivationScope::Stable, Validity::Days(7), NOW),
            Ok(Some(u32::try_from(NOW + 7 * DAY).expect("fits u32")))
        );
        assert_eq!(
            resolve_expiry(ActivationScope::Stable, Validity::Until(1_800_000_000), NOW),
            Ok(Some(1_800_000_000))
        );
    }

    #[test]
    fn a_seed_file_is_64_hex_digits_and_nothing_else() {
        let seed: Vec<String> = (0..32).map(|byte| format!("{byte:02x}")).collect();
        let text = seed.concat();
        assert_eq!(
            parse_seed(&text).ok(),
            Some([
                0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
                23, 24, 25, 26, 27, 28, 29, 30, 31
            ])
        );
        assert!(parse_seed(&format!("{text}\n")).is_ok());
        assert!(parse_seed(&text.to_ascii_uppercase()).is_ok());
        for hostile in [
            String::new(),
            text[..63].to_owned(),
            format!("{text}0"),
            format!("{text}\n\n"),
            format!(" {text}"),
            "z".repeat(64),
        ] {
            assert!(parse_seed(&hostile).is_err(), "{hostile:?}");
        }
    }

    #[test]
    fn issue_with_refuses_the_stable_default_and_signs_everything_else() {
        let issuer = Issuer::from_seed(&SEED).expect("the seed is accepted");
        assert_eq!(
            issuer.issue_with(&DEVICE, ActivationScope::Stable, Validity::Default, NOW),
            Err(IssueError::StableNeedsExplicitValidity)
        );
        let code = issuer
            .issue_with(&DEVICE, ActivationScope::Beta, Validity::Default, NOW)
            .expect("a beta code defaults to 30 days");
        assert_eq!(code.len(), crate::app::activation::code::CODE_LEN);
    }
}
