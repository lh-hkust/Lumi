//! Account management: platform accounts and their encrypted sessions
//! (T 1.9 / FR-AC-01; T 3.1 / FR-AC-04 multi-account).
//!
//! Sessions (Cookie credentials) are encrypted in SQLite and never
//! written to disk in plaintext or to logs:
//!
//! * [`cookies`] — the key-cookie vocabulary (which douyin cookies mark
//!   a login, which set a login session retains) and the redacted-Debug
//!   value type;
//! * [`cookies_txt`] — the cookies.txt import use case (T 4.8 / FR-AC-03,
//!   the J4 variant): the Netscape parse with its domain filter, the
//!   specific refusals, and the validate-and-land flow the paste lane
//!   shares;
//! * [`crypto`] — the KeyProvider seam (the OS-credential-vault master
//!   key, injectable for the platform-difference tests) and the
//!   per-record HKDF + AES-256-GCM sealing (INV-ACC-01/02);
//! * [`store`] — the `account` table (ciphertext + nonce only), the
//!   aggregate's full row shape, and the row edits (rename/delete);
//! * [`session`] — the Session state vocabulary **and the transition
//!   machine** (the §2.2 edge table, data-driven; every illegal pair
//!   refused);
//! * [`manage`] — the management use cases: the label rename (H1) and
//!   the deletion flow with the task-binding seam (IA-05 / A2);
//! * [`login`] — the WebView login flow: the independent login window,
//!   the cookie-store polling detector, and the abort semantics (J4);
//! * [`profile`] — the nickname resolution lane (T U.10): the landed
//!   login's one-shot user-info read that names the default label;
//! * [`mock_login`] — the loopback mock login page the automated
//!   scenarios drive;
//! * [`bridge_window`] — the hidden bridge window (T U.19): the §4.4
//!   fetch hook constant, the profile-owner accounting, the eval
//!   dispatch/collect lane, and the [`PageBridge`](crate::platform::
//!   douyin::bridge::PageBridge) port implementation;
//! * [`mock_bridge`] — the loopback mock bridge page the dev lane and
//!   the record/replay suites drive (T U.19, debug builds only);
//! * [`bridge_poc`] — the live douyin PoC's redacted digest and verdict
//!   (T U.19b, design §6's U-B1 gate; debug builds only);
//! * [`maintenance`] — the T 3.3 lane: the session inspection primitive
//!   (ACC-01's two detection moments), the `session_expired` domain
//!   event channel, and the daily inspection loop.
//! * [`supply`] — the T 3.4 lane: the creation gate (J3's hard rule)
//!   and the execution gate + session supply (`provide_session`, the
//!   context map's Identity→adapter contract realized as the engine's
//!   per-call handoff), plus the `last_used_at` writer.
//!
//! Multi-account (INV-ACC-02) is the T 3.1 upgrade over M1's
//! single-login surface: same-platform accounts coexist, each sealed
//! under its own per-record key; the accounts page lists, renames,
//! and deletes them through the [`manage`] use cases.

#[cfg(debug_assertions)]
pub mod bridge_poc;
pub mod bridge_window;
pub mod cookies;
pub mod cookies_txt;
pub mod crypto;
pub mod login;
pub mod maintenance;
pub mod manage;
#[cfg(debug_assertions)]
pub mod mock_bridge;
#[cfg(debug_assertions)]
pub mod mock_login;
pub mod paste;
pub mod probe;
pub mod profile;
pub mod session;
pub mod store;
pub mod supply;

use std::path::Path;
use std::sync::Arc;

use crate::account::cookies::KeyCookies;

pub use bridge_window::{BridgeProfileBook, BridgeWatch, BridgeWindowClient, BRIDGE_WINDOW_LABEL};
pub use cookies_txt::{CookiesTxtError, CookiesTxtOutcome, CookiesTxtParseError};
pub use crypto::{
    AccountCipher, CryptoError, KeyProvider, KeyringKeyProvider, MasterKeyError, SealedCookies,
    StaticKeyProvider,
};
pub use login::{
    complete_login, recover_session, LoginDetection, LoginError, LoginStateEvent, LoginWatch,
    ReloginError, LOGIN_WINDOW_LABEL,
};
pub use maintenance::{
    InspectionOutcome, InspectorConfig, InspectorHandle, MaintenanceError, SessionExpiredEvent,
};
pub use manage::{
    AccountBindingError, AccountBindings, BoundTaskRef, DeleteOutcome, DeletePreview, LabelRule,
    ManageError, NoAccountBindings, LABEL_MAX_CHARS,
};
pub use paste::{ParsedPaste, PasteLoginError, PasteLoginOutcome, PasteParseError};
pub use probe::{DouyinSessionProbe, ProbeError, ProbeOutcome, SessionProbe};
pub use profile::{DouyinNicknameResolver, NicknameResolver};
pub use session::{IllegalSessionTransition, SessionEvent, SessionStatus, UnknownSessionStatus};
pub use store::{AccountRecord, AccountStore, AccountStoreError, NewAccount, StatusWrite};
pub use supply::{CreationGate, RunSession, RunSessionSource, SupplyError};

/// The vault entry the master key lives under (service/account pair —
/// Windows Credential Manager via `keyring`).
pub const MASTER_KEY_SERVICE: &str = "LumiCatch";
/// The vault entry's account name (not a platform account — the master
/// key is per-install, not per-login).
pub const MASTER_KEY_ACCOUNT: &str = "account-master-key";

/// The managed account service: the store plus the cipher over the
/// vault master key plus the task-binding seam plus the session
/// probe, assembled once at startup.
///
/// The master-key provider is consulted exactly once, in
/// [`AccountService::init`] — the cipher then holds the key in memory
/// for the process's lifetime (decrypt-in-memory, INV-ACC-01). The
/// binding source is [`NoAccountBindings`] until T 3.4 lands the task
/// table's binding column (see [`manage`]'s docs for the seam's scope
/// split). The probe is [`DouyinSessionProbe`] in production and a
/// scripted mock in the automated suites (the paste flow's 验证 step
/// and T 3.3's maintenance lane share it). The `session_events`
/// channel is the `session_expired` domain event's bus (§3): the
/// maintenance lane sends, the app-side forwarder subscribes — see
/// [`maintenance`]'s docs.
pub struct AccountService {
    /// The account store (ciphertext + nonce rows).
    pub store: Arc<AccountStore>,
    /// The per-record cipher over the vault master key.
    pub cipher: Arc<AccountCipher>,
    /// The task-binding seam the deletion flow consults (the T 3.4
    /// swap point; `manage`'s docs).
    pub bindings: Arc<dyn AccountBindings>,
    /// The session validation probe (the paste flow now; T 3.3's
    /// ACC-01 detection lane next — one seam, both callers).
    pub probe: Arc<dyn SessionProbe>,
    /// The `session_expired` domain events (the maintenance lane's
    /// `active → expired` announcements; the payload is account_id +
    /// platform only, never session material).
    session_events: tokio::sync::broadcast::Sender<SessionExpiredEvent>,
}

impl AccountService {
    /// Opens the store on the app's database, derives the cipher from
    /// the platform vault master key (creating the key on first use),
    /// and wires the production binding source and probe.
    pub fn init(db_path: &Path) -> Result<Self, LoginError> {
        let provider = crypto::platform_key_provider()?;
        Self::init_with_provider(db_path, Box::new(provider))
    }

    /// The provider-injecting constructor (T 6.3 / FR-MD-03, the
    /// KeyProvider seam's selection point): everything [`init`] does,
    /// over an explicitly supplied master-key provider instead of the
    /// platform default.
    ///
    /// This is the mobile key-store path's landing zone: the account
    /// context takes no platform branch of its own (the D1 red line —
    /// the four core contexts stay platform-neutral); the *selection*
    /// of which provider an app assembles with belongs to the app
    /// assembly layer, which is free to inject the mobile
    /// implementation (an Android Keystore / iOS Keychain
    /// `KeyProvider` — see `crypto`'s module docs for the registered
    /// candidates and their gates) once a device-window PoC lands one
    /// through governance. Until then `init`'s default is what both
    /// shells assemble: the keyring provider, whose construction on a
    /// store-less platform (keyring 4.2 has no Android store, T 6.2's
    /// verified finding) fails with the readable `Vault` error — the
    /// account surface's documented degradation lane (readable error,
    /// never a wrong key, never a silent fallback).
    ///
    /// The offline seam contract is pinned by the mock-provider suite:
    /// an injected provider decides the master key (two services over
    /// two different providers cannot read each other's records), and
    /// a provider that answers the `Vault` error degrades exactly like
    /// the platform default does on a store-less platform.
    pub fn init_with_provider(
        db_path: &Path,
        provider: Box<dyn crypto::KeyProvider>,
    ) -> Result<Self, LoginError> {
        let store = Arc::new(AccountStore::open(db_path)?);
        tracing::debug!(vault = %provider.describe(), "account master key ready");
        let cipher = Arc::new(AccountCipher::new(provider.as_ref())?);
        Ok(Self::with_parts(
            store,
            cipher,
            Arc::new(NoAccountBindings),
            Arc::new(DouyinSessionProbe::new()),
        ))
    }

    /// Assembles a service from explicit parts — the test and dev
    /// lanes' construction (in-memory store, static key, scripted
    /// bindings and probe; no vault, no files).
    pub fn with_parts(
        store: Arc<AccountStore>,
        cipher: Arc<AccountCipher>,
        bindings: Arc<dyn AccountBindings>,
        probe: Arc<dyn SessionProbe>,
    ) -> Self {
        let (session_events, _) =
            tokio::sync::broadcast::channel(maintenance::SESSION_EVENT_CAPACITY);
        Self {
            store,
            cipher,
            bindings,
            probe,
            session_events,
        }
    }

    /// Clones the service's shared parts into a new value the blocking
    /// pool can own (every field is an `Arc` or a clonable channel
    /// sender — the clone shares state, it does not copy it). Private
    /// to the account context: the IPC and maintenance lanes are the
    /// only callers that move a service across an await.
    pub(crate) fn clone_parts(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            cipher: Arc::clone(&self.cipher),
            bindings: Arc::clone(&self.bindings),
            probe: Arc::clone(&self.probe),
            session_events: self.session_events.clone(),
        }
    }

    /// H1's use case: validate → rename → read back the row.
    pub fn rename_label(
        &self,
        account_id: &str,
        label: &str,
    ) -> Result<AccountRecord, ManageError> {
        manage::rename_label(&self.store, account_id, label)
    }

    /// IA-05/A2's preview: the account plus the tasks the deletion
    /// would unbind.
    pub fn preview_delete(&self, account_id: &str) -> Result<DeletePreview, ManageError> {
        manage::preview_delete(&self.store, self.bindings.as_ref(), account_id)
    }

    /// A2's delete: unbind the affected tasks, then remove the row.
    pub fn delete(&self, account_id: &str) -> Result<DeleteOutcome, ManageError> {
        manage::delete_account(&self.store, self.bindings.as_ref(), account_id)
    }

    /// FR-AC-06-A2's use case at the service level: recover one
    /// **expired** account with a freshly landed login (see
    /// [`login::recover_session`] — the free function the landing lane
    /// drives; this method is the IPC-side entry over the same parts).
    /// Blocking SQLite work on the caller's behalf: callers wrap this
    /// in `spawn_blocking`.
    pub fn recover_session(
        &self,
        account_id: &str,
        cookies: &KeyCookies,
    ) -> Result<crate::account::store::AccountRecord, ReloginError> {
        login::recover_session(&self.store, &self.cipher, account_id, cookies)
    }

    /// Applies one Session state transition to a persisted account —
    /// the primitive T 3.3's maintenance lane (ACC-01/02) drives the
    /// `expired` edges through: read the row, run the pure machine
    /// ([`SessionStatus::transition`]), execute the guarded write
    /// ([`AccountStore::set_status`]), and return the updated record.
    ///
    /// The `expired → active` recovery stamps `last_validated_at`
    /// (the recovery *is* a passing validation); every other edge
    /// leaves the audit columns alone.
    ///
    /// Blocking SQLite work on the caller's behalf: callers wrap this
    /// in `spawn_blocking` (the IPC layer's convention).
    pub fn apply_session_event(
        &self,
        account_id: &str,
        event: SessionEvent,
    ) -> Result<AccountRecord, SessionFlowError> {
        let record = self
            .store
            .get(account_id)?
            .ok_or(SessionFlowError::NotFound {
                account_id: account_id.to_owned(),
            })?;
        // The pure machine decides; an illegal pair refuses here with
        // the row untouched.
        let target = record.status.transition(event)?;
        // The recovery edge stamps the validation time (the recovered
        // transition arrives from a passing validation or a landed
        // re-login — both are "validated now").
        let validated_at = (target == SessionStatus::Active)
            .then(|| chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        match self
            .store
            .set_status(account_id, record.status, target, validated_at.as_deref())?
        {
            StatusWrite::Changed => {
                // Key names only — the transition line never carries
                // session material (INV-ACC-01).
                tracing::info!(
                    account_id,
                    platform = %record.platform,
                    from = record.status.code(),
                    to = target.code(),
                    "session state transitioned"
                );
                self.store
                    .get(account_id)?
                    .ok_or(SessionFlowError::NotFound {
                        account_id: account_id.to_owned(),
                    })
            }
            StatusWrite::Missing => Err(SessionFlowError::NotFound {
                account_id: account_id.to_owned(),
            }),
            StatusWrite::Guarded { actual } => Err(SessionFlowError::Guarded {
                account_id: account_id.to_owned(),
                expected: record.status,
                actual,
            }),
        }
    }
}

/// The session-transition use case's failure surface (see
/// [`AccountService::apply_session_event`]).
#[derive(Debug, thiserror::Error)]
pub enum SessionFlowError {
    /// No account row carries the id.
    #[error("no account with id {account_id}")]
    NotFound {
        /// The unknown account id.
        account_id: String,
    },
    /// The row's state does not accept the event — the pure machine's
    /// refusal (the row is untouched).
    #[error(transparent)]
    Illegal(#[from] IllegalSessionTransition),
    /// The row moved between the read and the guarded write — the
    /// CAS refused; the caller re-reads and retries.
    #[error(
        "the account {account_id} moved to {actual:?} before the write (expected {expected:?})"
    )]
    Guarded {
        /// The account id.
        account_id: String,
        /// The state the use case based its transition on.
        expected: SessionStatus,
        /// The state the row actually held at write time.
        actual: SessionStatus,
    },
    /// The store read or write failed.
    #[error(transparent)]
    Store(#[from] AccountStoreError),
}
