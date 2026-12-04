//! Account management: platform accounts and their encrypted sessions
//! (T 1.9 / FR-AC-01).
//!
//! Sessions (Cookie credentials) are encrypted in SQLite and never
//! written to disk in plaintext or to logs:
//!
//! * [`cookies`] — the key-cookie vocabulary (which douyin cookies mark
//!   a login, which set a login session retains) and the redacted-Debug
//!   value type;
//! * [`crypto`] — the OS-credential-vault master key and the
//!   per-record HKDF + AES-256-GCM sealing (INV-ACC-01/02);
//! * [`store`] — the `account` table (ciphertext + nonce only);
//! * [`login`] — the WebView login flow: the independent login window,
//!   the cookie-store polling detector, and the abort semantics (J4);
//! * [`mock_login`] — the loopback mock login page the automated
//!   scenarios drive.
//!
//! The account *management* surface (multi-account, labels, expiry) is
//! Phase 3 — M1 lands the single-douyin login flow only.

pub mod cookies;
pub mod crypto;
pub mod login;
pub mod mock_login;
pub mod store;

use std::path::Path;
use std::sync::Arc;

pub use crypto::{AccountCipher, CryptoError, MasterKeyError, MasterKeyProvider, SealedCookies};
pub use login::{LoginDetection, LoginError, LoginStateEvent, LoginWatch, LOGIN_WINDOW_LABEL};
pub use store::{AccountRecord, AccountStore, AccountStoreError, NewAccount};

/// The vault entry the master key lives under (service/account pair —
/// Windows Credential Manager via `keyring`).
pub const MASTER_KEY_SERVICE: &str = "LumiCatch";
/// The vault entry's account name (not a platform account — the master
/// key is per-install, not per-login).
pub const MASTER_KEY_ACCOUNT: &str = "account-master-key";

/// The managed account service: the store plus the cipher over the
/// vault master key, assembled once at startup.
///
/// The master-key provider is consulted exactly once, in
/// [`AccountService::init`] — the cipher then holds the key in memory
/// for the process's lifetime (decrypt-in-memory, INV-ACC-01).
pub struct AccountService {
    /// The account store (ciphertext + nonce rows).
    pub store: Arc<AccountStore>,
    /// The per-record cipher over the vault master key.
    pub cipher: Arc<AccountCipher>,
}

impl AccountService {
    /// Opens the store on the app's database and derives the cipher
    /// from the vault master key (creating the key on first use).
    pub fn init(db_path: &Path) -> Result<Self, LoginError> {
        let store = Arc::new(AccountStore::open(db_path)?);
        let provider = crypto::KeyringMasterKey::new(MASTER_KEY_SERVICE, MASTER_KEY_ACCOUNT)?;
        tracing::debug!(vault = %provider.describe(), "account master key ready");
        let cipher = Arc::new(AccountCipher::new(&provider)?);
        Ok(Self { store, cipher })
    }

    /// An in-memory service over a fixed master key — the automated
    /// suites' assembly (no vault, no files).
    #[cfg(test)]
    pub fn in_memory_for_tests() -> Result<Self, LoginError> {
        let store = Arc::new(AccountStore::open_in_memory()?);
        let cipher = Arc::new(AccountCipher::new(&crypto::StaticMasterKey::zero())?);
        Ok(Self { store, cipher })
    }
}
