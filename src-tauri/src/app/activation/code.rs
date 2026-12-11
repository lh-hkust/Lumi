//! The activation code: wire format, verification, and the failure
//! vocabulary (T 4.6 / FR-SH-09).
//!
//! Pure functions only — no platform reads, no clock, no files, no
//! network. The device fingerprint, the current time, the trust anchors
//! and the build's scope are all *parameters*, which is what makes the
//! verification table-driven (the scope × build matrix, the expired /
//! forged / other-device cases — the phase package's test strategy) and
//! the whole activation flow offline.
//!
//! ## Wire format
//!
//! ```text
//! LUMI1.<base64url-nopad(body ‖ signature)>
//! body      = version(1) ‖ fingerprint(16) ‖ expires_at(4, big-endian) ‖ scope(1)
//! scope     = 0x00 preview / 0x01 beta / 0x02 stable
//! signature = Ed25519("lumicatch/activation/v1" ‖ body)
//! ```
//!
//! `expires_at` is Unix seconds, `0` meaning "no expiry". The scope
//! names the builds the code may be used on (FR-SH-09 ACT-02); it sits
//! inside the signed body, like the device and the expiry, so no byte of
//! it can be changed without the issuer's private key. The body is 22
//! bytes and the whole code 121 characters.
//!
//! ## Verification order (ACT-01)
//!
//! Format → signature → device → scope → expiry: the first failing step
//! is the only one reported.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Serialize;

use super::fingerprint::{Fingerprint, FINGERPRINT_LEN};

/// The length of an Ed25519 verification key.
pub const PUBLIC_KEY_LEN: usize = 32;

/// An Ed25519 verification key — an issuer's public half.
pub type PublicKey = [u8; PUBLIC_KEY_LEN];

/// The activation code's text prefix: the version tag a reader can check
/// before anything is decoded.
pub const CODE_PREFIX: &str = "LUMI1";

const VERSION: u8 = 1;
/// Domain separation: signed ahead of the body so an activation
/// signature can never be confused with any other Ed25519 signature the
/// process produces or verifies.
const SIGNING_CONTEXT: &[u8] = b"lumicatch/activation/v1";

const FINGERPRINT_OFFSET: usize = 1;
const EXPIRY_OFFSET: usize = FINGERPRINT_OFFSET + FINGERPRINT_LEN;
const SCOPE_OFFSET: usize = EXPIRY_OFFSET + 4;
/// `version ‖ fingerprint ‖ expires_at ‖ scope`.
pub const BODY_LEN: usize = SCOPE_OFFSET + 1;
pub const SIGNATURE_LEN: usize = 64;
pub const WIRE_LEN: usize = BODY_LEN + SIGNATURE_LEN;
/// `LUMI1.` plus the unpadded base64url of the wire.
pub const CODE_LEN: usize = CODE_PREFIX.len() + 1 + 115;

/// The development issuer's public key — the public half of the key pair
/// whose seed lives in `src-tauri/.secrets/activation-dev.seed` (never in
/// git; FR-SH-09 ACT-05). Every build carries it; a stable build carries
/// it only to recognize development-signed codes and refuse them by name.
///
/// The production key is not a constant: it reaches a release build
/// through `LUMICATCH_ACTIVATION_PUBLIC_KEY` at compile time (see
/// `build_config`), so rotating it is a build-environment change.
pub const ACTIVATION_DEV_PUBLIC_KEY: PublicKey = [
    0x6e, 0xf7, 0x4d, 0xfa, 0x56, 0xfe, 0xc8, 0xd2, 0x10, 0xb1, 0x6b, 0x2b, 0x34, 0x40, 0x03, 0xa6,
    0xc4, 0x08, 0x6a, 0xdb, 0xd2, 0x83, 0x62, 0xf2, 0x28, 0x35, 0x36, 0x87, 0xe4, 0xbc, 0x5a, 0x4b,
];

/// Which builds an activation code may be used on (FR-SH-09 ACT-02).
/// The declaration order is the rank: a build accepts codes whose scope
/// is not below its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivationScope {
    /// Pre-release builds: not distributed through an update channel.
    /// Debug builds always belong here.
    Preview,
    /// Builds on the beta update channel.
    Beta,
    /// Builds on the stable update channel.
    Stable,
}

impl ActivationScope {
    /// The scope's wire byte.
    pub fn wire(self) -> u8 {
        match self {
            Self::Preview => 0x00,
            Self::Beta => 0x01,
            Self::Stable => 0x02,
        }
    }

    /// The scope a wire byte names; `None` for any other byte (such a
    /// code is not an activation code at all).
    pub fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            0x00 => Some(Self::Preview),
            0x01 => Some(Self::Beta),
            0x02 => Some(Self::Stable),
            _ => None,
        }
    }

    /// The scope's stable name (`preview` / `beta` / `stable`).
    pub fn code(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Beta => "beta",
            Self::Stable => "stable",
        }
    }
}

/// What a genuine activation code binds: the device it was issued for,
/// the builds it may be used on, and, optionally, when it stops being
/// valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivationPayload {
    /// The device fingerprint the code is bound to.
    pub fingerprint: Fingerprint,
    /// The first Unix second at which the code is no longer valid;
    /// `None` for a code that never expires.
    pub expires_at: Option<u32>,
    /// The builds the code may be used on.
    pub scope: ActivationScope,
}

/// The keys one build verifies activation codes against (ACT-02, ACT-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustAnchors {
    /// The production key, when this build carries one. A stable build
    /// always does — the build fails otherwise.
    pub release: Option<PublicKey>,
    /// The development key. Every build carries it; a stable build uses
    /// it only to recognize development-signed codes.
    pub development: PublicKey,
}

impl TrustAnchors {
    /// The development key alone — what a debug build trusts.
    pub fn development_only() -> Self {
        Self {
            release: None,
            development: ACTIVATION_DEV_PUBLIC_KEY,
        }
    }
}

/// Which private key signed a code whose signature verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signer {
    /// The production issuer.
    Release,
    /// The development issuer.
    Development,
}

/// The full classification of one code on one build — richer than
/// [`ActivationError`], because the activation record wants the payload
/// of a code it could not accept too (the UI names the code's edition).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Genuine, for this device, usable on this build, still in time.
    Valid(ActivationPayload),
    /// Usable on this build, but past its expiry.
    Expired(ActivationPayload),
    /// Genuine, issued for another device.
    DeviceMismatch,
    /// Genuine, but its scope is below this build's (ACT-02).
    ScopeMismatch(ActivationPayload),
    /// Signed with the development key on a stable build (ACT-02).
    DevSigned(ActivationPayload),
    /// Signed by neither trusted key.
    BadSignature,
    /// Not shaped like an activation code.
    InvalidCode,
}

/// Why an activation code was not accepted. Each variant is one stable
/// code the UI maps to its own sentence (ACT-01: only the first failing
/// step is reported, and every step reads differently).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationError {
    /// Not shaped like an activation code (truncated, wrong prefix, an
    /// unknown scope byte).
    InvalidCode,
    /// Well-formed but signed by neither trusted key — a forged or
    /// edited code.
    BadSignature,
    /// Genuine, but issued for another device (FR-SH-09-A2).
    DeviceMismatch,
    /// Genuine, but its scope is below this build's (FR-SH-09-A4). The
    /// payload is kept so the copy can name the code's edition.
    ScopeMismatch(ActivationPayload),
    /// Signed with the development key on a stable build
    /// (FR-SH-09-A9).
    DevSigned(ActivationPayload),
    /// Usable on this build, but its expiry has passed.
    Expired,
    /// This device's identifier could not be read, so no code can be
    /// issued for it or checked against it.
    FingerprintUnavailable,
    /// The activation record could not be written (or read back).
    StorageUnavailable,
}

impl ActivationError {
    /// The stable code — the `errors.<code>` locale key's suffix.
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidCode => "activation_invalid_code",
            Self::BadSignature => "activation_bad_signature",
            Self::DeviceMismatch => "activation_device_mismatch",
            Self::ScopeMismatch(_) => "activation_scope_mismatch",
            Self::DevSigned(_) => "activation_dev_signed",
            Self::Expired => "activation_expired",
            Self::FingerprintUnavailable => "activation_fingerprint_unavailable",
            Self::StorageUnavailable => "activation_storage_unavailable",
        }
    }

    /// The code's own scope, for the refusals whose copy names it.
    pub fn code_scope(self) -> Option<ActivationScope> {
        match self {
            Self::ScopeMismatch(payload) | Self::DevSigned(payload) => Some(payload.scope),
            _ => None,
        }
    }
}

impl std::fmt::Display for ActivationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidCode => "the text is not a well-formed activation code",
            Self::BadSignature => "the activation code's signature matches no trusted issuer",
            Self::DeviceMismatch => "the activation code was issued for another device",
            Self::ScopeMismatch(_) => "the activation code's scope is below this build's",
            Self::DevSigned(_) => "the activation code was signed with the development key",
            Self::Expired => "the activation code has expired",
            Self::FingerprintUnavailable => "this device's identifier could not be read",
            Self::StorageUnavailable => "the activation record could not be persisted",
        };
        f.write_str(message)
    }
}

impl std::error::Error for ActivationError {}

/// Classifies one activation code for one device on one build at one
/// instant. Pure.
pub fn inspect(
    code: &str,
    device: &Fingerprint,
    now_unix: u64,
    anchors: &TrustAnchors,
    build: ActivationScope,
) -> Verdict {
    let (payload, body, signature) = match parse(code) {
        Ok(parsed) => parsed,
        Err(_) => return Verdict::InvalidCode,
    };
    let signed = signed_bytes(&body);
    let signer = verify_signature(&signed, &signature, anchors);
    let Some(signer) = signer else {
        return Verdict::BadSignature;
    };
    if payload.fingerprint != *device {
        return Verdict::DeviceMismatch;
    }
    // The scope step (ACT-02). A development signature on a stable build
    // is refused by name before the scope is compared: that is the more
    // useful answer for the user who typed a beta code into the stable
    // edition (FR-SH-09-A9).
    if build == ActivationScope::Stable && signer == Signer::Development {
        return Verdict::DevSigned(payload);
    }
    if payload.scope < build {
        return Verdict::ScopeMismatch(payload);
    }
    if is_expired(&payload, now_unix) {
        return Verdict::Expired(payload);
    }
    Verdict::Valid(payload)
}

/// Verifies one activation code, answering the payload of a code that is
/// genuine, bound to `device`, usable on `build`, and in time — the
/// first failing step's error otherwise.
pub fn verify_code(
    code: &str,
    device: &Fingerprint,
    now_unix: u64,
    anchors: &TrustAnchors,
    build: ActivationScope,
) -> Result<ActivationPayload, ActivationError> {
    match inspect(code, device, now_unix, anchors, build) {
        Verdict::Valid(payload) => Ok(payload),
        Verdict::Expired(_) => Err(ActivationError::Expired),
        Verdict::DeviceMismatch => Err(ActivationError::DeviceMismatch),
        Verdict::ScopeMismatch(payload) => Err(ActivationError::ScopeMismatch(payload)),
        Verdict::DevSigned(payload) => Err(ActivationError::DevSigned(payload)),
        Verdict::BadSignature => Err(ActivationError::BadSignature),
        Verdict::InvalidCode => Err(ActivationError::InvalidCode),
    }
}

/// Checks the signature against the release key first, then the
/// development key, and answers the key that verified it.
fn verify_signature(
    signed: &[u8],
    signature: &[u8; SIGNATURE_LEN],
    anchors: &TrustAnchors,
) -> Option<Signer> {
    if let Some(release) = anchors.release {
        if UnparsedPublicKey::new(&ED25519, &release)
            .verify(signed, signature)
            .is_ok()
        {
            return Some(Signer::Release);
        }
    }
    if UnparsedPublicKey::new(&ED25519, &anchors.development)
        .verify(signed, signature)
        .is_ok()
    {
        return Some(Signer::Development);
    }
    None
}

/// Encodes one activation code from its payload and the issuer's
/// signature over that payload (the issuer-side half of the format; the
/// app itself only ever decodes).
pub fn encode(payload: &ActivationPayload, signature: &[u8; SIGNATURE_LEN]) -> String {
    let mut wire = Vec::with_capacity(WIRE_LEN);
    wire.extend_from_slice(&body_bytes(payload));
    wire.extend_from_slice(signature);
    format!("{CODE_PREFIX}.{}", URL_SAFE_NO_PAD.encode(wire))
}

/// The bytes the issuer signs for one payload — exposed so the signing
/// helper and the verifier can never disagree about them.
pub fn signing_input(payload: &ActivationPayload) -> Vec<u8> {
    signed_bytes(&body_bytes(payload))
}

fn body_bytes(payload: &ActivationPayload) -> [u8; BODY_LEN] {
    let mut body = [0u8; BODY_LEN];
    body[0] = VERSION;
    body[FINGERPRINT_OFFSET..EXPIRY_OFFSET].copy_from_slice(&payload.fingerprint);
    body[EXPIRY_OFFSET..SCOPE_OFFSET]
        .copy_from_slice(&payload.expires_at.unwrap_or(0).to_be_bytes());
    body[SCOPE_OFFSET] = payload.scope.wire();
    body
}

fn signed_bytes(body: &[u8]) -> Vec<u8> {
    let mut signed = Vec::with_capacity(SIGNING_CONTEXT.len() + body.len());
    signed.extend_from_slice(SIGNING_CONTEXT);
    signed.extend_from_slice(body);
    signed
}

/// A code is valid up to, not including, its expiry second.
pub(super) fn is_expired(payload: &ActivationPayload, now_unix: u64) -> bool {
    payload
        .expires_at
        .is_some_and(|at| u64::from(at) <= now_unix)
}

/// Decodes the wire format, ignoring whitespace the user's paste may
/// carry (line breaks, surrounding spaces). Answers the payload, the
/// signed body bytes, and the signature.
fn parse(
    code: &str,
) -> Result<(ActivationPayload, [u8; BODY_LEN], [u8; SIGNATURE_LEN]), ActivationError> {
    let compact: String = code
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    let encoded = compact
        .strip_prefix(CODE_PREFIX)
        .and_then(|rest| rest.strip_prefix('.'))
        .ok_or(ActivationError::InvalidCode)?;
    let mut wire = [0u8; WIRE_LEN];
    // `decode_slice` accepts any input that fits; a code shorter than the
    // wire is a truncation, not a code.
    let decoded_len = URL_SAFE_NO_PAD
        .decode_slice(encoded, &mut wire)
        .map_err(|_| ActivationError::InvalidCode)?;
    if decoded_len != WIRE_LEN {
        return Err(ActivationError::InvalidCode);
    }
    if wire[0] != VERSION {
        return Err(ActivationError::InvalidCode);
    }
    let scope =
        ActivationScope::from_wire(wire[SCOPE_OFFSET]).ok_or(ActivationError::InvalidCode)?;
    let mut fingerprint = [0u8; FINGERPRINT_LEN];
    fingerprint.copy_from_slice(&wire[FINGERPRINT_OFFSET..EXPIRY_OFFSET]);
    let raw_expiry = u32::from_be_bytes([
        wire[EXPIRY_OFFSET],
        wire[EXPIRY_OFFSET + 1],
        wire[EXPIRY_OFFSET + 2],
        wire[EXPIRY_OFFSET + 3],
    ]);
    let mut signature = [0u8; SIGNATURE_LEN];
    signature.copy_from_slice(&wire[BODY_LEN..]);
    let payload = ActivationPayload {
        fingerprint,
        expires_at: (raw_expiry != 0).then_some(raw_expiry),
        scope,
    };
    let body: [u8; BODY_LEN] = wire[..BODY_LEN]
        .try_into()
        .expect("the body slice is BODY_LEN bytes");
    Ok((payload, body, signature))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: Fingerprint = [0x11; FINGERPRINT_LEN];

    fn sample(expires_at: Option<u32>, scope: ActivationScope) -> ActivationPayload {
        ActivationPayload {
            fingerprint: DEVICE,
            expires_at,
            scope,
        }
    }

    #[test]
    fn the_wire_is_22_bytes_and_the_code_121_characters() {
        // version + fingerprint + expiry + scope = 22 bytes, plus the
        // detached Ed25519 signature = 86; base64url renders 86 bytes in
        // 115 characters, under a 6-character prefix.
        assert_eq!(BODY_LEN, 22);
        assert_eq!(WIRE_LEN, 86);
        let code = encode(&sample(None, ActivationScope::Beta), &[0xab; SIGNATURE_LEN]);
        assert_eq!(code.len(), CODE_LEN);
        assert_eq!(code.len(), 121);
    }

    #[test]
    fn encode_then_parse_round_trips_the_payload() {
        for scope in [
            ActivationScope::Preview,
            ActivationScope::Beta,
            ActivationScope::Stable,
        ] {
            for expires_at in [None, Some(1), Some(2_000_000_000), Some(u32::MAX)] {
                let payload = sample(expires_at, scope);
                let signature = [0x5a; SIGNATURE_LEN];
                let code = encode(&payload, &signature);
                let (parsed, body, parsed_signature) = parse(&code).expect("the code parses");
                assert_eq!(parsed, payload);
                assert_eq!(parsed_signature, signature);
                // The signed bytes are the documented layout.
                assert_eq!(body[0], VERSION);
                assert_eq!(&body[FINGERPRINT_OFFSET..EXPIRY_OFFSET], &DEVICE[..]);
                assert_eq!(
                    &body[EXPIRY_OFFSET..SCOPE_OFFSET],
                    &expires_at.unwrap_or(0).to_be_bytes()[..]
                );
                assert_eq!(body[SCOPE_OFFSET], scope.wire());
            }
        }
    }

    #[test]
    fn parse_tolerates_paste_whitespace_and_refuses_wrong_shapes() {
        let code = encode(&sample(None, ActivationScope::Preview), &[0; SIGNATURE_LEN]);
        let wrapped = format!("  {}\n", code);
        let split = format!("{}\r\n {}", &code[..40], &code[40..]);
        assert_eq!(
            parse(&wrapped).expect("trimmed code parses").0,
            sample(None, ActivationScope::Preview)
        );
        assert_eq!(
            parse(&split).expect("line-wrapped code parses").0,
            sample(None, ActivationScope::Preview)
        );

        for hostile in [
            String::new(),
            "not-a-code".to_owned(),
            format!("LUMI2.{}", &code[6..]),
            format!("{}.{}", code, "AAAA"),
            format!("LUMI1.{}", &code[6..code.len() - 1]),
            "LUMI1".to_owned(),
        ] {
            assert_eq!(parse(&hostile).unwrap_err(), ActivationError::InvalidCode);
        }
    }

    #[test]
    fn an_unknown_scope_byte_is_not_an_activation_code() {
        // Re-encode a well-formed wire with the scope byte set to a value
        // outside the three editions: the signature is never consulted.
        let payload = sample(None, ActivationScope::Beta);
        let code = encode(&payload, &[0; SIGNATURE_LEN]);
        let mut wire = [0u8; WIRE_LEN];
        URL_SAFE_NO_PAD
            .decode_slice(&code[6..], &mut wire)
            .expect("the wire decodes");
        wire[SCOPE_OFFSET] = 0x7f;
        let tampered = format!("{CODE_PREFIX}.{}", URL_SAFE_NO_PAD.encode(wire));
        assert_eq!(parse(&tampered).unwrap_err(), ActivationError::InvalidCode);
    }

    #[test]
    fn the_scope_rank_is_preview_below_beta_below_stable() {
        assert!(ActivationScope::Preview < ActivationScope::Beta);
        assert!(ActivationScope::Beta < ActivationScope::Stable);
        for scope in [
            ActivationScope::Preview,
            ActivationScope::Beta,
            ActivationScope::Stable,
        ] {
            assert_eq!(ActivationScope::from_wire(scope.wire()), Some(scope));
            assert_eq!(scope.code(), scope.code().to_ascii_lowercase());
        }
        assert_eq!(ActivationScope::from_wire(3), None);
    }

    #[test]
    fn the_development_public_key_is_a_well_formed_key() {
        assert_eq!(ACTIVATION_DEV_PUBLIC_KEY.len(), PUBLIC_KEY_LEN);
        assert_ne!(ACTIVATION_DEV_PUBLIC_KEY, [0u8; PUBLIC_KEY_LEN]);
    }
}
