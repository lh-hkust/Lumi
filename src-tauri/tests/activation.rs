//! T 4.6 / FR-SH-09 — the activation code's verification tables and the
//! activation state's lifecycle, all offline.
//!
//! The verification half is table-driven against the pure `code::inspect`:
//! the scope × build matrix, the signing key × build matrix, the
//! verification order (ACT-01), and the expired / forged / other-device /
//! malformed cases. Every matrix case passes its trust anchors and build
//! scope explicitly, with two test-only key pairs standing in for the
//! production and development issuers — no test depends on any private
//! key file. The state half drives `ActivationService` over a temporary
//! data directory the way the app does: activate, then "restart" by
//! loading the record again. Nothing here touches the network, the
//! business database, or the real app data directory.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use lumicatch_lib::app::activation::code::{
    inspect, verify_code, ActivationError, ActivationPayload, ActivationScope, TrustAnchors,
    Verdict, CODE_LEN,
};
use lumicatch_lib::app::activation::fingerprint::{
    fingerprint_hex, fingerprint_of, machine_fingerprint, machine_id, parse_fingerprint_hex,
    Fingerprint,
};
use lumicatch_lib::app::activation::issuing::Issuer;
use lumicatch_lib::app::activation::state::{
    gate_refusal_code, ActivationService, ActivationState, ACTIVATION_FILE_NAME, GATE_EXPIRED_CODE,
    GATE_FINGERPRINT_UNAVAILABLE_CODE, GATE_REQUIRED_CODE,
};
use lumicatch_lib::app::activation::{build_scope, build_trust_anchors, FingerprintError};

/// A key pair that exists only in this file — the stand-in for the
/// production issuer.
const PRODUCTION_SEED: [u8; 32] = [
    0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x69, 0x78, 0x87, 0x96, 0xa5, 0xb4, 0xc3, 0xd2, 0xe1, 0xf0,
    0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x0f, 0x1e,
];

/// A second key pair that exists only in this file — the stand-in for
/// the development issuer.
const DEVELOPMENT_SEED: [u8; 32] = [
    0xa1, 0xa1, 0xa1, 0xa1, 0xa2, 0xa2, 0xa2, 0xa2, 0xa3, 0xa3, 0xa3, 0xa3, 0xa4, 0xa4, 0xa4, 0xa4,
    0xb1, 0xb1, 0xb1, 0xb1, 0xb2, 0xb2, 0xb2, 0xb2, 0xb3, 0xb3, 0xb3, 0xb3, 0xb4, 0xb4, 0xb4, 0xb4,
];

/// A third key pair — "someone else" forging codes.
const FOREIGN_SEED: [u8; 32] = [
    0x7c, 0x7c, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20,
];

const THIS_DEVICE: Fingerprint = [0x5a; 16];
const OTHER_DEVICE: Fingerprint = [0xa5; 16];
const NOW: u64 = 1_700_000_000;

const SCOPES: [ActivationScope; 3] = [
    ActivationScope::Preview,
    ActivationScope::Beta,
    ActivationScope::Stable,
];

fn issuer(seed: &[u8; 32]) -> Issuer {
    Issuer::from_seed(seed).expect("every test seed is a valid Ed25519 seed")
}

fn production() -> Issuer {
    issuer(&PRODUCTION_SEED)
}

fn development() -> Issuer {
    issuer(&DEVELOPMENT_SEED)
}

/// Both trusted keys — what a pre-release or beta release build carries.
fn both_keys() -> TrustAnchors {
    TrustAnchors {
        release: Some(production().public_key()),
        development: development().public_key(),
    }
}

/// A unique temporary data directory, removed when the guard drops.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-activation-{label}-{}-{serial}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("the temporary data directory is created");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn record(&self) -> PathBuf {
        self.0.join(ACTIVATION_FILE_NAME)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A clock the test sets by hand.
struct ManualClock(Arc<AtomicUsize>);

impl ManualClock {
    fn new(now: u64) -> Self {
        Self(Arc::new(AtomicUsize::new(now as usize)))
    }
    fn set(&self, now: u64) {
        self.0.store(now as usize, Ordering::Relaxed);
    }
    fn source(&self) -> Arc<dyn Fn() -> u64 + Send + Sync> {
        let value = Arc::clone(&self.0);
        Arc::new(move || value.load(Ordering::Relaxed) as u64)
    }
}

/// An unstarted service over `dir` for `device`, on a build of `scope`
/// trusting `anchors`.
fn service(
    dir: &TempDir,
    anchors: TrustAnchors,
    scope: ActivationScope,
    device: Fingerprint,
) -> ActivationService {
    ActivationService::new(dir.path(), anchors, scope, Ok(device))
}

/// A loaded service trusting both test keys on a pre-release build.
async fn activated_service(dir: &TempDir, device: Fingerprint) -> ActivationService {
    service(dir, both_keys(), ActivationScope::Preview, device)
        .load()
        .await
}

// ---------------------------------------------------------------------------
// The wire format
// ---------------------------------------------------------------------------

#[test]
fn the_code_is_121_characters_and_carries_its_scope() {
    let code = production().issue(&THIS_DEVICE, ActivationScope::Beta, None);
    assert_eq!(code.len(), CODE_LEN);
    assert_eq!(code.len(), 121);
    assert_eq!(
        inspect(
            &code,
            &THIS_DEVICE,
            NOW,
            &both_keys(),
            ActivationScope::Preview
        ),
        Verdict::Valid(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Beta
        })
    );
}

#[test]
fn an_unknown_scope_byte_is_not_an_activation_code() {
    let code = production().issue(&THIS_DEVICE, ActivationScope::Beta, None);
    let mut wire = [0u8; lumicatch_lib::app::activation::code::WIRE_LEN];
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode_slice(&code[6..], &mut wire)
        .expect("the wire decodes");
    wire[lumicatch_lib::app::activation::code::BODY_LEN - 1] = 0x7f;
    let tampered = format!(
        "LUMI1.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(wire)
    );
    assert_eq!(
        inspect(
            &tampered,
            &THIS_DEVICE,
            NOW,
            &both_keys(),
            ActivationScope::Preview
        ),
        Verdict::InvalidCode
    );
}

// ---------------------------------------------------------------------------
// FR-SH-09-A4 / ACT-02: the scope × build matrix
// ---------------------------------------------------------------------------

/// The nine cells: a build accepts a production-signed code whose scope
/// is not below its own, and refuses a lower one by name.
#[test]
fn the_scope_matrix_accepts_codes_not_below_the_build() {
    let anchors = both_keys();
    for build in SCOPES {
        for code_scope in SCOPES {
            let code = production().issue(&THIS_DEVICE, code_scope, None);
            let verdict = inspect(&code, &THIS_DEVICE, NOW, &anchors, build);
            if code_scope < build {
                assert_eq!(
                    verdict,
                    Verdict::ScopeMismatch(ActivationPayload {
                        fingerprint: THIS_DEVICE,
                        expires_at: None,
                        scope: code_scope
                    }),
                    "a {code_scope:?} code on a {build:?} build"
                );
            } else {
                assert_eq!(
                    verdict,
                    Verdict::Valid(ActivationPayload {
                        fingerprint: THIS_DEVICE,
                        expires_at: None,
                        scope: code_scope
                    }),
                    "a {code_scope:?} code on a {build:?} build"
                );
            }
        }
    }
}

/// FR-SH-09-A9: a development-signed code follows the scope rule on
/// pre-release and beta builds, and is refused by name on a stable build
/// whatever its scope says.
#[test]
fn the_signing_key_matrix_refuses_development_codes_on_stable_by_name() {
    let anchors = both_keys();
    for build in SCOPES {
        for code_scope in SCOPES {
            let code = development().issue(&THIS_DEVICE, code_scope, None);
            let verdict = inspect(&code, &THIS_DEVICE, NOW, &anchors, build);
            let label = format!("a development-signed {code_scope:?} code on a {build:?} build");
            match (build, code_scope < build) {
                (ActivationScope::Stable, _) => assert_eq!(
                    verdict,
                    Verdict::DevSigned(ActivationPayload {
                        fingerprint: THIS_DEVICE,
                        expires_at: None,
                        scope: code_scope
                    }),
                    "{label}"
                ),
                (_, true) => assert_eq!(
                    verdict,
                    Verdict::ScopeMismatch(ActivationPayload {
                        fingerprint: THIS_DEVICE,
                        expires_at: None,
                        scope: code_scope
                    }),
                    "{label}"
                ),
                (_, false) => assert_eq!(
                    verdict,
                    Verdict::Valid(ActivationPayload {
                        fingerprint: THIS_DEVICE,
                        expires_at: None,
                        scope: code_scope
                    }),
                    "{label}"
                ),
            }
        }
    }
}

/// A build without the production key (a debug build) trusts the
/// development key only: a production-signed code is a bad signature
/// there, never the other way round.
#[test]
fn a_build_without_the_production_key_refuses_production_codes() {
    let anchors = TrustAnchors {
        release: None,
        development: development().public_key(),
    };
    let production_code = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);
    assert_eq!(
        inspect(
            &production_code,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::BadSignature
    );
    let development_code = development().issue(&THIS_DEVICE, ActivationScope::Preview, None);
    assert!(matches!(
        inspect(
            &development_code,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::Valid(_)
    ));
}

/// Both keys are tried before a code is called forged.
#[test]
fn a_code_is_forged_only_when_neither_trusted_key_verifies_it() {
    let anchors = both_keys();
    let forged = issuer(&FOREIGN_SEED).issue(&THIS_DEVICE, ActivationScope::Stable, None);
    assert_eq!(
        inspect(
            &forged,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::BadSignature
    );
    // A byte flipped in a genuine code is a forgery too.
    let genuine = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);
    let mut flipped = genuine.clone();
    flipped.replace_range(12..13, if &genuine[12..13] == "A" { "B" } else { "A" });
    assert_ne!(flipped, genuine);
    assert_eq!(
        inspect(
            &flipped,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::BadSignature
    );
}

// ---------------------------------------------------------------------------
// ACT-01: the verification order
// ---------------------------------------------------------------------------

#[test]
fn verification_reports_the_first_failing_step_only() {
    let anchors = both_keys();
    // Scope below the build AND expired: the scope is reported.
    let expired_low = production().issue(&THIS_DEVICE, ActivationScope::Preview, Some(1));
    assert_eq!(
        inspect(
            &expired_low,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        ),
        Verdict::ScopeMismatch(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: Some(1),
            scope: ActivationScope::Preview
        })
    );
    // Another device's code with a too-low scope: the device is reported.
    assert_eq!(
        inspect(
            &expired_low,
            &OTHER_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        ),
        Verdict::DeviceMismatch
    );
    // A forged code for another device with a low scope: the signature
    // is reported.
    let forged_low = issuer(&FOREIGN_SEED).issue(&OTHER_DEVICE, ActivationScope::Preview, Some(1));
    assert_eq!(
        inspect(
            &forged_low,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        ),
        Verdict::BadSignature
    );
    // A malformed code: the format, before anything else.
    assert_eq!(
        inspect(
            "LUMI1.nope",
            &OTHER_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        ),
        Verdict::InvalidCode
    );
}

// ---------------------------------------------------------------------------
// The error vocabulary
// ---------------------------------------------------------------------------

#[test]
fn every_refusal_has_its_own_stable_code() {
    let codes: Vec<&str> = [
        ActivationError::InvalidCode,
        ActivationError::BadSignature,
        ActivationError::DeviceMismatch,
        ActivationError::ScopeMismatch(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Beta,
        }),
        ActivationError::DevSigned(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Beta,
        }),
        ActivationError::Expired,
        ActivationError::FingerprintUnavailable,
        ActivationError::StorageUnavailable,
    ]
    .iter()
    .map(|error| error.code())
    .collect();
    let mut unique = codes.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), codes.len(), "{codes:?}");
    for code in &codes {
        assert_eq!(
            *code,
            code.to_ascii_lowercase(),
            "codes are lowercase stable identifiers"
        );
    }
    assert_eq!(
        ActivationError::ScopeMismatch(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Beta
        })
        .code(),
        "activation_scope_mismatch"
    );
    assert_eq!(
        ActivationError::DevSigned(ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Beta
        })
        .code(),
        "activation_dev_signed"
    );
}

/// `verify_code` folds the verdicts into the one-error shape the service
/// uses — each refusal keeps its distinct reason.
#[test]
fn verify_code_maps_every_verdict_to_its_own_error() {
    let anchors = both_keys();
    let genuine = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);
    let expired = production().issue(
        &THIS_DEVICE,
        ActivationScope::Stable,
        Some(u32::try_from(NOW).expect("fits u32")),
    );
    let forged = issuer(&FOREIGN_SEED).issue(&THIS_DEVICE, ActivationScope::Stable, None);

    assert_eq!(
        verify_code(
            &genuine,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        )
        .expect("genuine"),
        ActivationPayload {
            fingerprint: THIS_DEVICE,
            expires_at: None,
            scope: ActivationScope::Stable
        }
    );
    assert_eq!(
        verify_code(
            &genuine,
            &OTHER_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        )
        .unwrap_err(),
        ActivationError::DeviceMismatch
    );
    assert_eq!(
        verify_code(
            &expired,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        )
        .unwrap_err(),
        ActivationError::Expired
    );
    assert_eq!(
        verify_code(
            &forged,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        )
        .unwrap_err(),
        ActivationError::BadSignature
    );
    assert_eq!(
        verify_code(
            "garbage",
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Stable
        )
        .unwrap_err(),
        ActivationError::InvalidCode
    );

    // The user's paste may carry whitespace the issuer's copy did not.
    let wrapped = format!("  {}\n", genuine);
    assert!(verify_code(
        &wrapped,
        &THIS_DEVICE,
        NOW,
        &anchors,
        ActivationScope::Stable
    )
    .is_ok());
}

// ---------------------------------------------------------------------------
// FR-SH-09-A1: a valid code activates, and the state persists
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_valid_code_activates_and_the_state_persists() {
    let _logs = capture_logs();
    let dir = TempDir::new("persist");
    let code = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);

    let service = activated_service(&dir, THIS_DEVICE).await;
    assert_eq!(service.status().state, ActivationState::Unactivated);
    assert_eq!(service.status().build_scope, ActivationScope::Preview);

    let status = service
        .activate(&code)
        .await
        .expect("a valid code activates");
    assert_eq!(status.state, ActivationState::Activated);
    assert!(status.activated_at.is_some());
    assert_eq!(status.expires_at, None, "a no-expiry code has no expiry");
    assert_eq!(status.build_scope, ActivationScope::Preview);
    assert_eq!(status.code_scope, Some(ActivationScope::Stable));
    assert!(status.device_code.is_some());
    assert!(service.is_activated());
    assert!(dir.record().exists(), "the record lands on disk");

    // "Restart": a fresh service over the same data directory reads the
    // same record and reaches the same state — nothing is held in memory.
    let restarted = activated_service(&dir, THIS_DEVICE).await;
    assert_eq!(restarted.status().state, ActivationState::Activated);
    assert!(restarted.is_activated());
    assert_eq!(restarted.status().activated_at, status.activated_at);
}

#[tokio::test]
async fn an_activated_code_that_lapses_reads_as_expired() {
    let _logs = capture_logs();
    let dir = TempDir::new("lapse");
    let clock = ManualClock::new(NOW);
    let service = ActivationService::new(
        dir.path(),
        both_keys(),
        ActivationScope::Preview,
        Ok(THIS_DEVICE),
    )
    .with_clock(clock.source())
    .load()
    .await;
    let expires_at = u32::try_from(NOW + 10).expect("fits u32");
    let code = production().issue(&THIS_DEVICE, ActivationScope::Stable, Some(expires_at));

    let status = service.activate(&code).await.expect("still in time");
    assert_eq!(status.state, ActivationState::Activated);
    assert_eq!(status.expires_at, Some(i64::from(expires_at)));
    assert_eq!(service.expires_at(), Some(u64::from(expires_at)));

    clock.set(NOW + 10);
    assert_eq!(service.status().state, ActivationState::Expired);
    assert!(!service.is_activated());
    assert_eq!(service.gate_refusal_code(), Some(GATE_EXPIRED_CODE));
}

#[tokio::test]
async fn a_pasted_code_with_surrounding_whitespace_activates() {
    let _logs = capture_logs();
    let dir = TempDir::new("whitespace");
    let service = activated_service(&dir, THIS_DEVICE).await;
    let code = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);
    let pasted = format!(" {}\r\n{} ", &code[..20], &code[20..]);

    let status = service
        .activate(&pasted)
        .await
        .expect("the paste activates");
    assert_eq!(status.state, ActivationState::Activated);
    let record = std::fs::read_to_string(dir.record()).expect("the record exists");
    assert!(
        record.contains(&code),
        "the stored code is the compact form"
    );
}

// ---------------------------------------------------------------------------
// FR-SH-09-A4: a beta code across builds
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_beta_code_is_refused_by_a_stable_build_and_accepted_below() {
    let _logs = capture_logs();
    let beta_code = development().issue(&THIS_DEVICE, ActivationScope::Beta, None);

    // A stable build refuses it with the scope-mismatch code.
    let dir = TempDir::new("beta-on-stable");
    let stable = service(&dir, both_keys(), ActivationScope::Stable, THIS_DEVICE)
        .load()
        .await;
    let error = stable.activate(&beta_code).await.unwrap_err();
    // On a stable build the development signature is the more specific
    // refusal: the scope rule is not even reached.
    assert_eq!(error.code(), "activation_dev_signed");

    let production_beta = production().issue(&THIS_DEVICE, ActivationScope::Beta, None);
    let error = stable.activate(&production_beta).await.unwrap_err();
    assert_eq!(error.code(), "activation_scope_mismatch");
    assert_eq!(error.code_scope(), Some(ActivationScope::Beta));
    assert_eq!(stable.status().state, ActivationState::Unactivated);

    // Beta and pre-release builds accept both.
    for build in [ActivationScope::Preview, ActivationScope::Beta] {
        let dir = TempDir::new("beta-below");
        let service = service(&dir, both_keys(), build, THIS_DEVICE).load().await;
        let status = service
            .activate(&beta_code)
            .await
            .expect("accepted below stable");
        assert_eq!(status.state, ActivationState::Activated);
        assert_eq!(status.build_scope, build);
        assert_eq!(status.code_scope, Some(ActivationScope::Beta));
    }
}

// ---------------------------------------------------------------------------
// FR-SH-09-A2 / the hostile codes: refused, with their own reason
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_code_bound_to_another_device_is_refused_and_persists_nothing() {
    let _logs = capture_logs();
    let dir = TempDir::new("mismatch");
    let service = activated_service(&dir, THIS_DEVICE).await;
    let code = production().issue(&OTHER_DEVICE, ActivationScope::Stable, None);

    assert_eq!(
        service.activate(&code).await.unwrap_err(),
        ActivationError::DeviceMismatch
    );
    assert_eq!(service.status().state, ActivationState::Unactivated);
    assert!(!dir.record().exists(), "a refused code leaves no record");
}

#[tokio::test]
async fn a_record_copied_from_another_device_does_not_activate_this_one() {
    let _logs = capture_logs();
    let dir = TempDir::new("copied");
    let foreign_record = production().issue(&OTHER_DEVICE, ActivationScope::Stable, None);
    write_record(&dir, &foreign_record);

    let service = activated_service(&dir, THIS_DEVICE).await;
    let status = service.status();
    assert_eq!(status.state, ActivationState::DeviceMismatch);
    assert!(!service.is_activated());
    assert_eq!(status.activated_at, None);
    assert_eq!(service.gate_refusal_code(), Some(GATE_REQUIRED_CODE));
}

/// FR-SH-09-H2's automatic half: a record the current build cannot use
/// (a beta code, after the app updated to the stable edition) reads as
/// `scope_mismatch` — back to the standard edition, asking for a code
/// for the current edition.
#[tokio::test]
async fn a_record_whose_scope_does_not_fit_the_build_reads_as_scope_mismatch() {
    let _logs = capture_logs();
    let dir = TempDir::new("scope-record");
    let beta_record = production().issue(&THIS_DEVICE, ActivationScope::Beta, None);
    write_record(&dir, &beta_record);

    let scoped = service(&dir, both_keys(), ActivationScope::Stable, THIS_DEVICE)
        .load()
        .await;
    let status = scoped.status();
    assert_eq!(status.state, ActivationState::ScopeMismatch);
    assert_eq!(status.code_scope, Some(ActivationScope::Beta));
    assert_eq!(status.build_scope, ActivationScope::Stable);
    assert!(!scoped.is_activated());
    assert_eq!(scoped.gate_refusal_code(), Some(GATE_REQUIRED_CODE));

    // A development-signed record on a stable build reads the same way.
    let dir = TempDir::new("dev-record");
    write_record(
        &dir,
        &development().issue(&THIS_DEVICE, ActivationScope::Stable, None),
    );
    let dev_signed = service(&dir, both_keys(), ActivationScope::Stable, THIS_DEVICE)
        .load()
        .await;
    assert_eq!(dev_signed.status().state, ActivationState::ScopeMismatch);
}

#[tokio::test]
async fn a_forged_code_is_refused() {
    let _logs = capture_logs();
    let dir = TempDir::new("forged");
    let service = activated_service(&dir, THIS_DEVICE).await;
    let forged = issuer(&FOREIGN_SEED).issue(&THIS_DEVICE, ActivationScope::Stable, None);

    assert_eq!(
        service.activate(&forged).await.unwrap_err(),
        ActivationError::BadSignature
    );
    assert_eq!(service.status().state, ActivationState::Unactivated);
    assert!(!dir.record().exists());
}

#[tokio::test]
async fn an_expired_code_is_refused() {
    let _logs = capture_logs();
    let dir = TempDir::new("expired");
    let service = activated_service(&dir, THIS_DEVICE).await;
    let expired = production().issue(
        &THIS_DEVICE,
        ActivationScope::Stable,
        Some(u32::try_from(NOW).expect("fits u32")),
    );

    assert_eq!(
        service.activate(&expired).await.unwrap_err(),
        ActivationError::Expired
    );
    assert!(!dir.record().exists());
}

#[tokio::test]
async fn a_malformed_code_is_refused() {
    let _logs = capture_logs();
    let dir = TempDir::new("malformed");
    let service = activated_service(&dir, THIS_DEVICE).await;

    for hostile in ["", "   ", "LUMI1", "LUMI1.", "LUMI1.AAAA", "hello world"] {
        assert_eq!(
            service.activate(hostile).await.unwrap_err(),
            ActivationError::InvalidCode,
            "{hostile:?}"
        );
    }
    assert!(!dir.record().exists());
}

#[tokio::test]
async fn a_record_whose_code_was_edited_reads_as_invalid() {
    let _logs = capture_logs();
    let dir = TempDir::new("edited");
    let service = activated_service(&dir, THIS_DEVICE).await;
    service
        .activate(&production().issue(&THIS_DEVICE, ActivationScope::Stable, None))
        .await
        .expect("activates");

    // Edit the stored code (extend it) — the record now carries a code
    // that is not the issuer's.
    let record = std::fs::read_to_string(dir.record()).expect("the record exists");
    let edited = record.replace("LUMI1.", "LUMI1.X");
    assert_ne!(record, edited, "the edit changed the record");
    std::fs::write(dir.record(), edited).expect("the record is rewritten");

    let restarted = activated_service(&dir, THIS_DEVICE).await;
    assert_eq!(restarted.status().state, ActivationState::Invalid);
    assert!(!restarted.is_activated());
}

#[tokio::test]
async fn an_unreadable_record_leaves_the_state_empty_and_activation_still_works() {
    let _logs = capture_logs();
    let dir = TempDir::new("unreadable");
    std::fs::write(dir.record(), "this is not JSON").expect("a damaged record");
    let service = activated_service(&dir, THIS_DEVICE).await;
    assert_eq!(service.status().state, ActivationState::Unactivated);

    let status = service
        .activate(&production().issue(&THIS_DEVICE, ActivationScope::Stable, None))
        .await
        .expect("activating over a damaged record works");
    assert_eq!(status.state, ActivationState::Activated);
}

#[tokio::test]
async fn an_unavailable_device_refuses_activation_and_the_gate_does_not_point_at_it() {
    let _logs = capture_logs();
    let dir = TempDir::new("no-device");
    let service = ActivationService::new(
        dir.path(),
        both_keys(),
        ActivationScope::Preview,
        Err(FingerprintError::ReadFailed("injected".to_owned())),
    )
    .load()
    .await;
    assert_eq!(
        service.status().state,
        ActivationState::FingerprintUnavailable
    );
    assert_eq!(service.status().device_code, None);

    assert_eq!(
        service
            .activate(&production().issue(&THIS_DEVICE, ActivationScope::Stable, None))
            .await
            .unwrap_err(),
        ActivationError::FingerprintUnavailable
    );
    // ACT-06: the gate names the unreadable identifier — its copy never
    // sends the user to the activation entry, where no path exists.
    assert_eq!(
        service.gate_refusal_code(),
        Some(GATE_FINGERPRINT_UNAVAILABLE_CODE)
    );
}

/// The whole state → gate-code table lives in one place.
#[test]
fn the_gate_refusal_follows_the_state() {
    assert_eq!(gate_refusal_code(ActivationState::Activated), None);
    assert_eq!(
        gate_refusal_code(ActivationState::Expired),
        Some(GATE_EXPIRED_CODE)
    );
    assert_eq!(
        gate_refusal_code(ActivationState::FingerprintUnavailable),
        Some(GATE_FINGERPRINT_UNAVAILABLE_CODE)
    );
    for state in [
        ActivationState::Unactivated,
        ActivationState::DeviceMismatch,
        ActivationState::ScopeMismatch,
        ActivationState::Invalid,
    ] {
        assert_eq!(gate_refusal_code(state), Some(GATE_REQUIRED_CODE));
    }
}

// ---------------------------------------------------------------------------
// The device fingerprint: stable, the same hash on every platform
// ---------------------------------------------------------------------------

#[test]
fn the_real_machine_fingerprint_is_stable_across_reads() {
    // The platform read through the public entry point, three times —
    // the same machine must answer the same value.
    let mut reads = Vec::new();
    for _ in 0..3 {
        reads.push(machine_fingerprint().expect("this test machine has an identifier"));
    }
    assert!(reads.windows(2).all(|pair| pair[0] == pair[1]), "{reads:?}");
    assert_eq!(
        reads[0],
        fingerprint_of(&machine_id().expect("this test machine has an identifier"))
    );
    // The user-facing device code is a stable text form of the same value.
    assert_eq!(fingerprint_hex(&reads[0]), fingerprint_hex(&reads[0]));
}

/// FR-SH-09-A15: the identifiers the three platforms yield are hashed
/// the same way — stable per text, distinct across texts.
#[test]
fn the_device_fingerprint_is_stable_for_each_platform_sample() {
    let samples = [
        ("windows", "4c4c4544-0042-3010-8058-b4c04f593532"),
        ("macos", "16F9A6C1-9D4E-5B3A-8C27-1E0D5F9A4B6C"),
        ("linux", "b08a1c1de2f64b7f9a3e5d1c0b9a8f7e"),
    ];
    for (platform, sample) in samples {
        let first = fingerprint_of(sample);
        for _ in 0..4 {
            assert_eq!(fingerprint_of(sample), first, "{platform}");
        }
    }
    let digests: Vec<Fingerprint> = samples
        .iter()
        .map(|(_, sample)| fingerprint_of(sample))
        .collect();
    for (index, digest) in digests.iter().enumerate() {
        for other in &digests[index + 1..] {
            assert_ne!(digest, other, "two platform samples must not collide");
        }
    }
}

/// The device code's text form is what the user sends to the issuer; the
/// issuer's tool parses it back to the very bytes that get signed.
#[tokio::test]
async fn a_code_issued_for_the_reported_device_code_activates_this_device() {
    let _logs = capture_logs();
    let device = fingerprint_of("a-device-identifier-for-the-round-trip");
    let dir = TempDir::new("device-code");
    let service = ActivationService::new(
        dir.path(),
        both_keys(),
        ActivationScope::Preview,
        Ok(device),
    )
    .load()
    .await;

    let reported = service
        .status()
        .device_code
        .expect("the device code is reported");
    let parsed = parse_fingerprint_hex(&reported).expect("the device code parses");
    assert_eq!(parsed, device);
    let code = production().issue(&parsed, ActivationScope::Stable, None);

    assert_eq!(
        service.activate(&code).await.expect("activates").state,
        ActivationState::Activated
    );
}

// ---------------------------------------------------------------------------
// The development issuer and the shipped trust anchor (a golden sample)
// ---------------------------------------------------------------------------

/// The code in `fixtures/activation_dev_issued_code.txt` was printed by
/// the development issuer tool for the sample device below. A debug build
/// is a pre-release build trusting the development key, so it must accept
/// the sample — this pins the tool-to-app chain with the built-in
/// `ACTIVATION_DEV_PUBLIC_KEY` (the only test that uses the constant).
/// Replacing the constant (a key rotation) fails it deliberately:
/// re-issue the sample in the same change.
#[tokio::test]
async fn the_development_issuer_sample_verifies_against_the_shipped_trust_anchor() {
    let _logs = capture_logs();
    let code = include_str!("fixtures/activation_dev_issued_code.txt").trim();
    let device = parse_fingerprint_hex("5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a")
        .expect("the sample device code parses");

    // A debug build is always the pre-release scope, whatever the
    // machine's environment says (ACT-05).
    assert_eq!(build_scope(), ActivationScope::Preview);
    assert_eq!(build_trust_anchors(), TrustAnchors::development_only());

    let verdict = inspect(code, &device, NOW, &build_trust_anchors(), build_scope());
    assert_eq!(
        verdict,
        Verdict::Valid(ActivationPayload {
            fingerprint: device,
            expires_at: None,
            scope: ActivationScope::Stable
        })
    );
    // The same code stays another device's code everywhere else.
    assert_eq!(
        inspect(
            code,
            &OTHER_DEVICE,
            NOW,
            &build_trust_anchors(),
            build_scope()
        ),
        Verdict::DeviceMismatch
    );
}

// ---------------------------------------------------------------------------
// The hostile samples (`tests/fixtures/hostile_activation_*`)
// ---------------------------------------------------------------------------

/// Every malformed-code sample in the fixture is refused, and the one
/// wire-shaped sample with a zero signature is a forgery, not a format
/// error: the two refusals the user must be able to tell apart.
#[test]
fn the_hostile_code_samples_are_refused_with_their_own_reasons() {
    let anchors = both_keys();
    let samples: Vec<&str> = include_str!("fixtures/hostile_activation_codes.txt")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(
        samples.len() >= 9,
        "the fixture carries its sample set: {}",
        samples.len()
    );

    let (unknown_scope, rest) = samples.split_last().expect("samples exist");
    let (wire_shaped, malformed) = rest.split_last().expect("samples exist");
    for sample in malformed {
        assert_eq!(
            inspect(
                sample,
                &THIS_DEVICE,
                NOW,
                &anchors,
                ActivationScope::Preview
            ),
            Verdict::InvalidCode,
            "{sample:?}"
        );
        assert_eq!(
            verify_code(
                sample,
                &THIS_DEVICE,
                NOW,
                &anchors,
                ActivationScope::Preview
            )
            .unwrap_err(),
            ActivationError::InvalidCode
        );
    }
    assert_eq!(
        inspect(
            wire_shaped,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::BadSignature
    );
    assert_eq!(
        inspect(
            unknown_scope,
            &THIS_DEVICE,
            NOW,
            &anchors,
            ActivationScope::Preview
        ),
        Verdict::InvalidCode
    );
}

/// A damaged or hand-edited record is never trusted: a record payload
/// without its code, or with fields of the wrong type, leaves the state
/// empty ("not activated") — it can never read as an activated device.
#[tokio::test]
async fn a_hostile_record_payload_leaves_the_state_empty() {
    let _logs = capture_logs();
    for sample in [
        include_str!("fixtures/hostile_activation_record_missing_code.json"),
        include_str!("fixtures/hostile_activation_record_wrong_types.json"),
    ] {
        let dir = TempDir::new("hostile-record");
        std::fs::write(dir.record(), sample).expect("the hostile record is written");

        let service = activated_service(&dir, THIS_DEVICE).await;
        assert_eq!(
            service.status().state,
            ActivationState::Unactivated,
            "{sample}"
        );
        assert!(!service.is_activated(), "{sample}");
        assert_eq!(service.status().activated_at, None, "{sample}");
    }
}

// ---------------------------------------------------------------------------
// Logging: the code itself never reaches the log
// ---------------------------------------------------------------------------

/// The process-wide log sink every capturing test writes into.
static LOG_SINK: std::sync::OnceLock<LogBuffer> = std::sync::OnceLock::new();

/// A shared in-memory log sink (the account suite's capture pattern).
#[derive(Clone, Default)]
struct LogBuffer(Arc<std::sync::Mutex<String>>);

impl LogBuffer {
    fn text(&self) -> String {
        self.0.lock().expect("the log buffer lock").clone()
    }
}

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut buffer = self.0.lock().expect("the log buffer lock");
        buffer.push_str(&String::from_utf8_lossy(buf));
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the capturing subscriber on the calling thread for as long as
/// the returned guard lives (see `the_activation_log_never_carries_the_code_text`).
fn capture_logs() -> tracing::subscriber::DefaultGuard {
    let sink = LOG_SINK.get_or_init(LogBuffer::default).clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(sink)
        .finish();
    tracing::subscriber::set_default(subscriber)
}

#[tokio::test]
async fn the_activation_log_never_carries_the_code_text() {
    let _logs = capture_logs();
    let dir = TempDir::new("log");
    let service = activated_service(&dir, THIS_DEVICE).await;
    let genuine = production().issue(&THIS_DEVICE, ActivationScope::Stable, None);
    service.activate(&genuine).await.expect("activates");
    let forged = issuer(&FOREIGN_SEED).issue(&THIS_DEVICE, ActivationScope::Stable, None);
    let _ = service.activate(&forged).await;

    let log_text = LOG_SINK.get().expect("the sink is installed").text();
    assert!(log_text.contains("activation succeeded"), "{log_text}");
    assert!(log_text.contains("activation refused"), "{log_text}");
    // Neither the accepted nor the refused code appears in any form.
    for code in [&genuine, &forged] {
        assert!(
            !log_text.contains(code.as_str()),
            "the log carries a code:\n{log_text}"
        );
        assert!(
            !log_text.contains(&code[..24]),
            "the log carries a code prefix:\n{log_text}"
        );
    }
}

// ---------------------------------------------------------------------------
// Offline: the activation module reaches for no network API
// ---------------------------------------------------------------------------

#[test]
fn the_activation_module_references_no_network_api() {
    let module_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app/activation");
    let mut sources = Vec::new();
    collect_sources(&module_dir, &mut sources);

    for path in &sources {
        let text = std::fs::read_to_string(path).expect("the module source is readable");
        for api in [
            "reqwest",
            "TcpStream",
            "UdpSocket",
            "TcpListener",
            "tokio::net",
            "std::net",
            "hyper",
            "tauri_plugin_http",
        ] {
            assert!(
                !text.contains(api),
                "{} references the network API `{api}` — activation must verify offline",
                path.display()
            );
        }
    }
}

/// Writes an activation record the way an earlier activation would have.
fn write_record(dir: &TempDir, code: &str) {
    std::fs::write(
        dir.record(),
        format!("{{\"schema\":1,\"code\":\"{code}\",\"activated_at\":{NOW}}}"),
    )
    .expect("the record is written");
}

fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the module directory is readable") {
        let path = entry.expect("the directory entry is readable").path();
        if path.is_dir() {
            collect_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}
