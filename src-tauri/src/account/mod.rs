//! Account management: platform accounts and their encrypted sessions
//! (T 1.9 / FR-AC-01; T 3.1 / FR-AC-04 multi-account).
//!
//! Sessions (Cookie credentials) are encrypted in SQLite and never
//! written to disk in plaintext or to logs:
//!
//! * [`cookies`] — the key-cookie vocabulary (which douyin cookies mark
//!   a login, which set a login session retains) and the redacted-Debug
//!   value type;
//! * [`crypto`] — the KeyProvider seam (the OS-credential-vault master
//!   key, injectable for the platform-difference tests) and the
//!   per-record HKDF + AES-256-GCM sealing (INV-ACC-01/02);
//! * [`store`] — the `account` table (ciphertext + nonce only), the
//!   aggregate's full row shape, and the row edits (rename/delete);
//! * [`session`] — the Session status vocabulary (the state machine's
//!   stored values; transition semantics land with T 3.2/T 3.3);
//! * [`manage`] — the management use cases: the label rename (H1) and
//!   the deletion flow with the task-binding seam (IA-05 / A2);
//! * [`login`] — the WebView login flow: the independent login window,
//!   the cookie-store polling detector, and the abort semantics (J4);
//! * [`mock_login`] — the loopback mock login page the automated
//!   scenarios drive.
//!
//! Multi-account (INV-ACC-02) is the T 3.1 upgrade over M1's
//! single-login surface: same-platform accounts coexist, each sealed
//! under its own per-record key; the accounts page lists, renames,
//! and deletes them through the [`manage`] use cases.

pub mod cookies;
pub mod crypto;
pub mod login;
pub mod manage;
pub mod mock_login;
pub mod session;
pub mod store;

use std::path::Path;
use std::sync::Arc;

pub use crypto::{
    AccountCipher, CryptoError, KeyProvider, KeyringKeyProvider, MasterKeyError, SealedCookies,
    StaticKeyProvider,
};
pub use login::{LoginDetection, LoginError, LoginStateEvent, LoginWatch, LOGIN_WINDOW_LABEL};
pub use manage::{
    AccountBindingError, AccountBindings, BoundTaskRef, DeleteOutcome, DeletePreview, LabelRule,
    ManageError, NoAccountBindings, LABEL_MAX_CHARS,
};
pub use session::{SessionStatus, UnknownSessionStatus};
pub use store::{AccountRecord, AccountStore, AccountStoreError, NewAccount};

/// The vault entry the master key lives under (service/account pair —
/// Windows Credential Manager via `keyring`).
pub const MASTER_KEY_SERVICE: &str = "LumiCatch";
/// The vault entry's account name (not a platform account — the master
/// key is per-install, not per-login).
pub const MASTER_KEY_ACCOUNT: &str = "account-master-key";

/// The managed account service: the store plus the cipher over the
/// vault master key plus the task-binding seam, assembled once at
/// startup.
///
/// The master-key provider is consulted exactly once, in
/// [`AccountService::init`] — the cipher then holds the key in memory
/// for the process's lifetime (decrypt-in-memory, INV-ACC-01). The
/// binding source is [`NoAccountBindings`] until T 3.4 lands the task
/// table's binding column (see [`manage`]'s docs for the seam's scope
/// split).
pub struct AccountService {
    /// The account store (ciphertext + nonce rows).
    pub store: Arc<AccountStore>,
    /// The per-record cipher over the vault master key.
    pub cipher: Arc<AccountCipher>,
    /// The task-binding seam the deletion flow consults (the T 3.4
    /// swap point; `manage`'s docs).
    pub bindings: Arc<dyn AccountBindings>,
}

impl AccountService {
    /// Opens the store on the app's database, derives the cipher from
    /// the platform vault master key (creating the key on first use),
    /// and wires the production binding source.
    pub fn init(db_path: &Path) -> Result<Self, LoginError> {
        let store = Arc::new(AccountStore::open(db_path)?);
        let provider = crypto::platform_key_provider()?;
        tracing::debug!(vault = %provider.describe(), "account master key ready");
        let cipher = Arc::new(AccountCipher::new(&provider)?);
        Ok(Self::with_parts(store, cipher, Arc::new(NoAccountBindings)))
    }

    /// Assembles a service from explicit parts — the test and dev
    /// lanes' construction (in-memory store, static key, scripted
    /// bindings; no vault, no files).
    pub fn with_parts(
        store: Arc<AccountStore>,
        cipher: Arc<AccountCipher>,
        bindings: Arc<dyn AccountBindings>,
    ) -> Self {
        Self {
            store,
            cipher,
            bindings,
        }
    }

    /// An in-memory service over a fixed master key — the automated
    /// suites' assembly (no vault, no files).
    #[cfg(test)]
    pub fn in_memory_for_tests() -> Result<Self, LoginError> {
        let store = Arc::new(AccountStore::open_in_memory()?);
        let cipher = Arc::new(AccountCipher::new(&crypto::StaticKeyProvider::zero())?);
        Ok(Self::with_parts(store, cipher, Arc::new(NoAccountBindings)))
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
}
