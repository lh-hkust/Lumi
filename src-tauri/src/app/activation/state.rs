//! The activation state (T 4.6 / FR-SH-09): whether this device is
//! activated on this build, persisted as the activation code itself.
//!
//! The state is Shell-owned (context map: the Shell context owns "设置项、
//! 激活状态"), so it lives in its own small file under the app data
//! directory — never in the business database — and nothing here reaches
//! into another context. The record is the code plus the moment it was
//! activated; every launch re-verifies the stored code offline against
//! this device, this build's scope and keys, and the clock, so a code
//! that expires, a record copied from another machine, or an edited
//! record is caught without any server and without a second source of
//! truth.
//!
//! The expiry is judged against the clock on every read (ACT-04): a code
//! that lapses while the app runs reads as expired from that instant.
//!
//! All file I/O goes through `tokio::fs` inside async functions — the
//! commands await it on the async runtime, never on the main thread.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use super::code::{
    self, ActivationError, ActivationPayload, ActivationScope, TrustAnchors, Verdict,
};
use super::fingerprint::{fingerprint_hex, Fingerprint, FingerprintError};

/// The activation record's file name inside the app data directory.
pub const ACTIVATION_FILE_NAME: &str = "activation.json";

/// The record's schema version; a reader that meets another value treats
/// the record as unreadable rather than guessing.
const SCHEMA: u8 = 1;

/// The gate's refusal code when the device was never activated, or its
/// record does not apply (never activated, another device's record, an
/// invalid record, a code for another edition).
pub const GATE_REQUIRED_CODE: &str = "activation_required";

/// The gate's refusal code when an activation has lapsed (ACT-04).
pub const GATE_EXPIRED_CODE: &str = "activation_gate_expired";

/// The gate's refusal code when the device identifier cannot be read
/// (ACT-06). Its copy never points the user at activation: that path is
/// closed in this state.
pub const GATE_FINGERPRINT_UNAVAILABLE_CODE: &str = "activation_gate_fingerprint_unavailable";

/// The activation state as the user meets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationState {
    /// No activation record exists on this device.
    Unactivated,
    /// A genuine code for this device, usable on this build, is in force.
    Activated,
    /// The code was usable on this build and for this device, but has
    /// lapsed (ACT-04: back to the standard edition).
    Expired,
    /// The record's code is genuine but was issued for another device —
    /// a record copied over, or the operating system reinstalled
    /// (FR-SH-09-A2, the 换机 case).
    DeviceMismatch,
    /// The record's code cannot be used on this build: its scope is
    /// below the build's, or it was signed with the development key on
    /// a stable build (ACT-02 — e.g. a beta code after the app updated
    /// to the stable edition, FR-SH-09-H2).
    ScopeMismatch,
    /// A record exists but does not verify as a trusted issuer's code.
    Invalid,
    /// This device's identifier could not be read: no code can be issued
    /// for it, and none can be checked (ACT-06).
    FingerprintUnavailable,
}

/// The activation snapshot the UI renders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivationStatus {
    /// The state itself.
    pub state: ActivationState,
    /// This device's code — what the user sends to the issuer. `None`
    /// when the device identifier is unavailable.
    pub device_code: Option<String>,
    /// When the current code was activated (Unix seconds).
    pub activated_at: Option<i64>,
    /// When the current code stops being valid (Unix seconds); `None`
    /// for a code that never expires or when no genuine code is stored.
    pub expires_at: Option<i64>,
    /// The scope of this build (ACT-02).
    pub build_scope: ActivationScope,
    /// The scope of the stored code, when a genuine one is stored.
    pub code_scope: Option<ActivationScope>,
}

/// The on-disk record: the code, re-verified on every launch.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRecord {
    schema: u8,
    code: String,
    activated_at: i64,
}

/// The stored record, classified once at load or activation; the
/// still-in-force variant is re-judged against the clock on every read.
#[derive(Debug, Clone)]
enum Stored {
    Valid(ActivationPayload, i64),
    Expired(ActivationPayload, i64),
    DeviceMismatch,
    ScopeMismatch(ActivationPayload, i64),
    Invalid,
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The activation service: one per process, managed as Tauri state.
pub struct ActivationService {
    path: PathBuf,
    anchors: TrustAnchors,
    build: ActivationScope,
    device: Result<Fingerprint, FingerprintError>,
    now: Clock,
    stored: RwLock<Option<Stored>>,
}

impl ActivationService {
    /// A service over `data_dir`'s activation record, verifying against
    /// `anchors` for the build scope `build`. The state starts as "no
    /// record"; call [`load`](Self::load) to read and verify what is
    /// stored.
    pub fn new(
        data_dir: impl Into<PathBuf>,
        anchors: TrustAnchors,
        build: ActivationScope,
        device: Result<Fingerprint, FingerprintError>,
    ) -> Self {
        Self {
            path: data_dir.into().join(ACTIVATION_FILE_NAME),
            anchors,
            build,
            device,
            now: Arc::new(unix_now),
            stored: RwLock::new(None),
        }
    }

    /// Replaces the clock — the test seam for expiry scenarios.
    pub fn with_clock(mut self, now: Clock) -> Self {
        self.now = now;
        self
    }

    /// Reads and verifies the stored activation record. A record that is
    /// missing leaves the state empty; one that cannot be read is logged
    /// and treated the same way (the user can activate again — startup
    /// never fails on this file).
    pub async fn load(self) -> Self {
        let record = self.read_record().await;
        let now = (self.now)();
        let stored = record.map(|record| self.classify(&record, now));
        if let Some(stored) = stored.as_ref() {
            if !matches!(stored, Stored::Valid(..)) {
                tracing::warn!(
                    state = ?self.state_at(Some(stored), now),
                    "the stored activation record does not apply to this device or build"
                );
            }
        }
        *self.stored.write().expect("the activation state lock") = stored;
        self
    }

    /// Verifies `code` for this device on this build and, on success,
    /// persists it as the activation record. A refused code changes
    /// nothing on disk.
    pub async fn activate(&self, code: &str) -> Result<ActivationStatus, ActivationError> {
        let Some(device) = self.device.as_ref().copied().ok() else {
            return Err(ActivationError::FingerprintUnavailable);
        };
        let now = (self.now)();
        let payload = code::verify_code(code, &device, now, &self.anchors, self.build)
            .inspect_err(|error| {
                // The refusal's reason only — never the code text.
                tracing::info!(reason = error.code(), "activation refused");
            })?;
        let record = StoredRecord {
            schema: SCHEMA,
            code: code
                .chars()
                .filter(|character| !character.is_whitespace())
                .collect(),
            activated_at: i64::try_from(now).unwrap_or(i64::MAX),
        };
        self.persist(&record).await?;

        // Read back through the file: the record the next launch
        // verifies is what counts, not the write's return value.
        let Some(reread) = self.read_record().await else {
            return Err(ActivationError::StorageUnavailable);
        };
        let stored = self.classify(&reread, now);
        if !matches!(stored, Stored::Valid(..)) {
            return Err(ActivationError::StorageUnavailable);
        }
        tracing::info!(
            scope = payload.scope.code(),
            expires_at = payload.expires_at,
            "activation succeeded; the record is persisted"
        );
        *self.stored.write().expect("the activation state lock") = Some(stored);
        Ok(self.status())
    }

    /// The current activation snapshot, judged against the clock at the
    /// moment of the call (ACT-04).
    pub fn status(&self) -> ActivationStatus {
        let now = (self.now)();
        let stored = self
            .stored
            .read()
            .expect("the activation state lock")
            .clone();
        let payload = match &stored {
            Some(Stored::Valid(payload, _))
            | Some(Stored::Expired(payload, _))
            | Some(Stored::ScopeMismatch(payload, _)) => Some(*payload),
            _ => None,
        };
        ActivationStatus {
            state: self.state_at(stored.as_ref(), now),
            device_code: self.device.as_ref().ok().map(fingerprint_hex),
            activated_at: match &stored {
                Some(Stored::Valid(_, at))
                | Some(Stored::Expired(_, at))
                | Some(Stored::ScopeMismatch(_, at)) => Some(*at),
                _ => None,
            },
            expires_at: payload
                .and_then(|payload| payload.expires_at)
                .map(i64::from),
            build_scope: self.build,
            code_scope: payload.map(|payload| payload.scope),
        }
    }

    /// Whether activation is in force right now.
    pub fn is_activated(&self) -> bool {
        self.status().state == ActivationState::Activated
    }

    /// The gate's stable refusal code for the current state: `None` when
    /// activated, otherwise the one sentence-worth code the gated
    /// commands answer (ACT-04, ACT-06).
    pub fn gate_refusal_code(&self) -> Option<&'static str> {
        gate_refusal_code(self.status().state)
    }

    /// The instant the in-force code lapses (Unix seconds); `None` when
    /// no time-limited genuine code is stored.
    pub fn expires_at(&self) -> Option<u64> {
        let stored = self.stored.read().expect("the activation state lock");
        match &*stored {
            Some(Stored::Valid(payload, _)) | Some(Stored::Expired(payload, _)) => {
                payload.expires_at.map(u64::from)
            }
            _ => None,
        }
    }

    fn state_at(&self, stored: Option<&Stored>, now: u64) -> ActivationState {
        if self.device.is_err() {
            return ActivationState::FingerprintUnavailable;
        }
        match stored {
            None => ActivationState::Unactivated,
            Some(Stored::Valid(payload, _)) if code::is_expired(payload, now) => {
                ActivationState::Expired
            }
            Some(Stored::Valid(..)) => ActivationState::Activated,
            Some(Stored::Expired(..)) => ActivationState::Expired,
            Some(Stored::DeviceMismatch) => ActivationState::DeviceMismatch,
            Some(Stored::ScopeMismatch(..)) => ActivationState::ScopeMismatch,
            Some(Stored::Invalid) => ActivationState::Invalid,
        }
    }

    /// Classifies a record read from disk against this device and build.
    fn classify(&self, record: &StoredRecord, now: u64) -> Stored {
        if record.schema != SCHEMA {
            return Stored::Invalid;
        }
        let Ok(device) = self.device.as_ref().copied() else {
            return Stored::Invalid;
        };
        match code::inspect(&record.code, &device, now, &self.anchors, self.build) {
            Verdict::Valid(payload) => Stored::Valid(payload, record.activated_at),
            Verdict::Expired(payload) => Stored::Expired(payload, record.activated_at),
            Verdict::DeviceMismatch => Stored::DeviceMismatch,
            Verdict::ScopeMismatch(payload) | Verdict::DevSigned(payload) => {
                Stored::ScopeMismatch(payload, record.activated_at)
            }
            Verdict::BadSignature | Verdict::InvalidCode => Stored::Invalid,
        }
    }

    /// The stored record, or `None` when there is none (or it cannot be
    /// read — logged, never fatal).
    async fn read_record(&self) -> Option<StoredRecord> {
        let bytes = match tokio::fs::read(&self.path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "the activation record could not be read"
                );
                return None;
            }
        };
        match serde_json::from_slice::<StoredRecord>(&bytes) {
            Ok(record) => Some(record),
            Err(error) => {
                tracing::warn!(%error, "the activation record is not readable JSON");
                None
            }
        }
    }

    /// Writes the record atomically: a temporary file beside the target,
    /// then a rename over it — a crash mid-write never leaves a half
    /// record that would read as "not activated" on the next launch.
    async fn persist(&self, record: &StoredRecord) -> Result<(), ActivationError> {
        let bytes = serde_json::to_vec_pretty(record).map_err(|error| {
            tracing::error!(%error, "the activation record could not be serialized");
            ActivationError::StorageUnavailable
        })?;
        if let Some(parent) = self.path.parent() {
            if let Err(error) = tokio::fs::create_dir_all(parent).await {
                tracing::error!(
                    path = %parent.display(),
                    %error,
                    "the activation record's directory could not be created"
                );
                return Err(ActivationError::StorageUnavailable);
            }
        }
        let temporary = self.path.with_extension("json.tmp");
        let write = async {
            tokio::fs::write(&temporary, &bytes).await?;
            tokio::fs::rename(&temporary, &self.path).await
        };
        if let Err(error) = write.await {
            tracing::error!(
                path = %self.path.display(),
                %error,
                "the activation record could not be written"
            );
            return Err(ActivationError::StorageUnavailable);
        }
        Ok(())
    }
}

/// The gate's stable refusal code for a state (see
/// [`ActivationService::gate_refusal_code`]). Pure, so the table of
/// state → code is tested directly.
pub fn gate_refusal_code(state: ActivationState) -> Option<&'static str> {
    match state {
        ActivationState::Activated => None,
        ActivationState::Expired => Some(GATE_EXPIRED_CODE),
        ActivationState::FingerprintUnavailable => Some(GATE_FINGERPRINT_UNAVAILABLE_CODE),
        ActivationState::Unactivated
        | ActivationState::DeviceMismatch
        | ActivationState::ScopeMismatch
        | ActivationState::Invalid => Some(GATE_REQUIRED_CODE),
    }
}

/// The wall clock in Unix seconds (never negative: a clock before the
/// epoch reads as the epoch).
fn unix_now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp().max(0)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::activation::code::{PublicKey, TrustAnchors};

    const KEY: PublicKey = [7; 32];
    const DEVICE: Fingerprint = [0x31; 16];

    fn service() -> ActivationService {
        ActivationService::new(
            std::env::temp_dir(),
            TrustAnchors {
                release: None,
                development: KEY,
            },
            ActivationScope::Preview,
            Ok(DEVICE),
        )
    }

    fn stored(code: &str, activated_at: i64) -> StoredRecord {
        StoredRecord {
            schema: SCHEMA,
            code: code.to_owned(),
            activated_at,
        }
    }

    #[test]
    fn without_a_record_the_state_is_unactivated() {
        let service = service();
        let status = service.status();
        assert_eq!(status.state, ActivationState::Unactivated);
        assert_eq!(
            status.device_code.as_deref(),
            Some(fingerprint_hex(&DEVICE).as_str())
        );
        assert_eq!(status.activated_at, None);
        assert_eq!(status.expires_at, None);
        assert_eq!(status.build_scope, ActivationScope::Preview);
        assert_eq!(status.code_scope, None);
        assert!(!service.is_activated());
    }

    #[test]
    fn an_unreadable_device_reports_before_any_record() {
        let service = ActivationService::new(
            std::env::temp_dir(),
            TrustAnchors {
                release: None,
                development: KEY,
            },
            ActivationScope::Preview,
            Err(FingerprintError::UnsupportedPlatform),
        );
        let status = service.status();
        assert_eq!(status.state, ActivationState::FingerprintUnavailable);
        assert_eq!(status.device_code, None);
        assert!(!service.is_activated());
    }

    #[test]
    fn a_foreign_schema_or_a_bad_code_classifies_as_invalid() {
        let service = service();
        assert!(matches!(
            service.classify(&stored("LUMI1.nope", 1), 0),
            Stored::Invalid
        ));
        let mut foreign = stored("", 1);
        foreign.schema = 9;
        assert!(matches!(service.classify(&foreign, 0), Stored::Invalid));
    }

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
        // Three different sentences, never one bare refusal.
        let distinct = [
            GATE_REQUIRED_CODE,
            GATE_EXPIRED_CODE,
            GATE_FINGERPRINT_UNAVAILABLE_CODE,
        ];
        let mut sorted: Vec<&str> = distinct.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 3);
    }

    #[test]
    fn the_status_serializes_in_camel_case_for_the_renderer() {
        let json = serde_json::to_value(service().status()).expect("the status serializes");
        assert_eq!(json["state"], "unactivated");
        assert_eq!(json["deviceCode"], fingerprint_hex(&DEVICE));
        assert_eq!(json["activatedAt"], serde_json::Value::Null);
        assert_eq!(json["buildScope"], "preview");
        assert_eq!(json["codeScope"], serde_json::Value::Null);
    }
}
