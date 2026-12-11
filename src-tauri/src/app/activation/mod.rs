//! Activation codes (T 4.6 / FR-SH-09) — the Shell context's own module.
//!
//! An activation code is an issuer-signed statement of "device X may use
//! the builds of scope S until time T". The app verifies it entirely
//! offline: it derives this device's fingerprint, checks the code's
//! Ed25519 signature against the keys this build trusts, then checks the
//! device binding, the scope against the build's own, and the expiry —
//! no server, no network, no account.
//!
//! ## The context boundary
//!
//! This module is the activation context the phase package asks for: an
//! `app/` module that imports nothing from `core`, `storage`, `account`
//! or `platform`. The activation state is the Shell's to own (context
//! map), it is persisted in its own file rather than the business
//! database, and the business contexts never hear of activation — the
//! gate sits in the IPC command layer (see `ui::activation`). The
//! `tests/activation_isolation.rs` suite pins both directions as a
//! source-level assertion, together with the key-handling rules (the
//! only 32-byte constant here is the development public key; no private
//! seed is in the tree).
//!
//! ## Layout
//!
//! | Module | Holds |
//! |--------|-------|
//! | [`code`] | the wire format, the scope × build verification order, and the failure vocabulary (pure) |
//! | [`fingerprint`] | the device fingerprint and the per-platform identifier sources |
//! | [`state`] | the persisted activation record and the managed service |
//! | [`build_config`] | the build-time scope and production-key decision (shared with `build.rs`) |
//! | [`issuing`] | the issuer-side signer and expiry policy (development tooling and tests) |
//!
//! ## What this module does not decide
//!
//! * The production key pair — its generation and custody are a release
//!   gate (T 4.10). This build carries the production key only when the
//!   build environment provided it.
//! * Which commands the gate covers — that is FR-SH-09's gating matrix
//!   and lives with the gate, not here.

pub mod build_config;
pub mod code;
pub mod fingerprint;
pub mod issuing;
pub mod state;

pub use build_config::BuildConfig;
pub use code::{
    ActivationError, ActivationPayload, ActivationScope, PublicKey, Signer, TrustAnchors,
    ACTIVATION_DEV_PUBLIC_KEY,
};
pub use fingerprint::{
    fingerprint_hex, machine_fingerprint, parse_fingerprint_hex, Fingerprint, FingerprintError,
};
pub use state::{ActivationService, ActivationState, ActivationStatus, ACTIVATION_FILE_NAME};

/// The build-time scope the build script resolved (`preview` / `beta` /
/// `stable`); see [`build_config`]. A debug build is always `preview`.
pub fn build_scope() -> ActivationScope {
    match env!("LUMICATCH_ACTIVATION_BUILD_SCOPE") {
        "beta" => ActivationScope::Beta,
        "stable" => ActivationScope::Stable,
        _ => ActivationScope::Preview,
    }
}

/// The keys this build verifies activation codes against (ACT-02,
/// ACT-05): the development key always, the production key when the
/// build script embedded one.
pub fn build_trust_anchors() -> TrustAnchors {
    TrustAnchors {
        release: build_config::parse_public_key(env!("LUMICATCH_ACTIVATION_RELEASE_PUBLIC_KEY")),
        development: ACTIVATION_DEV_PUBLIC_KEY,
    }
}
