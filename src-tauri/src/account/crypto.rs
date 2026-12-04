//! Cookie encryption at rest (T 1.9 / INV-ACC-01 / INV-ACC-02).
//!
//! Every account record is sealed independently: a per-install master
//! key lives in the **OS credential vault** (Windows Credential Manager,
//! via the `keyring` crate — the architecture's keyring-derived-key
//! decision), and each record's AES-256-GCM key is derived from it with
//! HKDF-SHA256 (`salt = account_id`, `info = platform`), so:
//!
//! * the database alone (ciphertext + nonce) is useless without the OS
//!   vault entry — INV-ACC-01's at-rest guarantee;
//! * no two records share a key, and a record's ciphertext is bound to
//!   its own `account_id` through the GCM additional-data field —
//!   INV-ACC-02's per-record independent encryption (M1 stores one
//!   account and still follows this shape, so Phase 3's multi-account
//!   support needs no storage rework);
//! * plaintext exists only in memory between read and seal (or unseal
//!   and use) — never a file, never a log line.
//!
//! Testing seam: [`MasterKeyProvider`] keeps the vault behind a trait —
//! [`KeyringMasterKey`] is the production provider,
//! [`StaticMasterKey`] is the tests' (the vault itself is thin enough
//! that the compile + the real login run are its verification).

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;

/// The master key's byte length (AES-256).
pub const MASTER_KEY_LEN: usize = 32;

/// The AES-GCM nonce length (96 bits — the GCM standard length).
pub const NONCE_LEN: usize = 12;

/// The derived key's byte length (AES-256).
const DERIVED_KEY_LEN: usize = 32;

/// Where the master key lives: the OS credential vault.
#[derive(Debug, thiserror::Error)]
pub enum MasterKeyError {
    /// The vault entry could not be created, read, or written
    /// (Windows Credential Manager failure, or no supported store on
    /// this platform — M1 targets Windows).
    #[error("the OS credential vault is unavailable: {0}")]
    Vault(String),
    /// A stored master key has the wrong length — a corrupted or
    /// foreign vault entry; refusing it is safer than deriving keys
    /// from it.
    #[error("the stored master key has an unexpected length ({found} bytes, expected {expected})")]
    Corrupt { found: usize, expected: usize },
}

/// Supplies the per-install master key, creating it on first use.
pub trait MasterKeyProvider: Send + Sync {
    /// Returns the 32-byte master key, creating and persisting a random
    /// one when the vault holds none yet.
    fn master_key(&self) -> Result<[u8; MASTER_KEY_LEN], MasterKeyError>;
}

/// The production provider: the master key lives in the OS credential
/// vault under a fixed service/account pair (Windows Credential
/// Manager via `keyring`).
///
/// The stored value is 32 random bytes; the vault entry itself carries
/// no cookie material (only the key *encrypting* it), and the cookie
/// ciphertext lives in SQLite — neither store alone yields a session.
pub struct KeyringMasterKey {
    service: String,
    account: String,
    keyring: keyring::Entry,
}

impl KeyringMasterKey {
    /// The vault entry for this app's account master key.
    pub fn new(
        service: impl Into<String>,
        account: impl Into<String>,
    ) -> Result<Self, MasterKeyError> {
        let (service, account) = (service.into(), account.into());
        let keyring = keyring::Entry::new(&service, &account)
            .map_err(|error| MasterKeyError::Vault(error.to_string()))?;
        Ok(Self {
            service,
            account,
            keyring,
        })
    }

    /// This provider's vault coordinates (service/account) — safe to
    /// log; the vault never holds cookie values, only the master key.
    pub fn describe(&self) -> String {
        format!("{}/{}", self.service, self.account)
    }
}

impl MasterKeyProvider for KeyringMasterKey {
    fn master_key(&self) -> Result<[u8; MASTER_KEY_LEN], MasterKeyError> {
        // Read → validate → return; create random on absent; a corrupt
        // entry is refused (never silently rotated — a wrong-length or
        // undecodable entry may be a foreign one).
        match self.keyring.get_password() {
            Ok(stored) => unarmor_master_key(&stored),
            Err(keyring::Error::NoEntry) => {
                let key: [u8; MASTER_KEY_LEN] = rand::random();
                self.keyring
                    .set_password(&armor_master_key(&key))
                    .map_err(|error| MasterKeyError::Vault(error.to_string()))?;
                Ok(key)
            }
            Err(error) => Err(MasterKeyError::Vault(error.to_string())),
        }
    }
}

/// The tests' provider: a fixed key, no vault.
pub struct StaticMasterKey([u8; MASTER_KEY_LEN]);

impl StaticMasterKey {
    /// Wraps a fixed 32-byte key.
    pub fn new(key: [u8; MASTER_KEY_LEN]) -> Self {
        Self(key)
    }

    /// A fixed all-zero key (test convenience).
    pub fn zero() -> Self {
        Self([0u8; MASTER_KEY_LEN])
    }
}

impl MasterKeyProvider for StaticMasterKey {
    fn master_key(&self) -> Result<[u8; MASTER_KEY_LEN], MasterKeyError> {
        Ok(self.0)
    }
}

// ---------------------------------------------------------------------------
// Per-record sealing
// ---------------------------------------------------------------------------

/// One record's sealed cookie set: the AES-GCM nonce plus the
/// ciphertext. Both columns are stored in SQLite; the plaintext
/// never is (INV-ACC-01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedCookies {
    /// The 96-bit AES-GCM nonce for this record.
    pub nonce: [u8; NONCE_LEN],
    /// The AES-256-GCM ciphertext over the Cookie header text.
    pub ciphertext: Vec<u8>,
}

/// The per-record encryption failure.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// Sealing or opening failed (AES-GCM rejects, RNG failure).
    #[error("cookie encryption failed: {0}")]
    Aead(String),
}

/// Seals and opens one account record's cookie set with the record's
/// own derived key.
pub struct AccountCipher {
    master: [u8; MASTER_KEY_LEN],
}

impl AccountCipher {
    /// Builds the cipher over a master key (the vault provider is
    /// consulted once here — the key then lives only in this service's
    /// memory).
    pub fn new(provider: &dyn MasterKeyProvider) -> Result<Self, MasterKeyError> {
        Ok(Self {
            master: provider.master_key()?,
        })
    }

    /// The record's HKDF-derived AES-256 key:
    /// HKDF-SHA256(ikm = master, salt = account_id, info = platform).
    fn derived_key(&self, account_id: &str, platform: &str) -> Key<Aes256Gcm> {
        let hkdf = Hkdf::<Sha256>::new(Some(account_id.as_bytes()), &self.master);
        let mut okm = [0u8; DERIVED_KEY_LEN];
        hkdf.expand(platform.as_bytes(), &mut okm)
            .expect("the 32-byte HKDF-SHA256 output length is valid");
        Key::<Aes256Gcm>::clone_from_slice(&okm)
    }

    /// Seals the Cookie header text for one record. A fresh random
    /// nonce per call — sealing the same text twice yields different
    /// ciphertexts.
    pub fn seal(
        &self,
        account_id: &str,
        platform: &str,
        cookie_header: &str,
    ) -> Result<SealedCookies, CryptoError> {
        let cipher = Aes256Gcm::new(&self.derived_key(account_id, platform));
        // GCM binds the ciphertext to the record id, so a ciphertext can
        // never be replayed as another account's session.
        let payload = Payload {
            msg: cookie_header.as_bytes(),
            aad: account_id.as_bytes(),
        };
        let nonce_bytes: [u8; NONCE_LEN] = rand::random();
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher
            .encrypt(nonce, payload)
            .map_err(|error| CryptoError::Aead(error.to_string()))?;
        Ok(SealedCookies {
            nonce: nonce_bytes,
            ciphertext,
        })
    }

    /// Opens one record's sealed cookie set back into the Cookie
    /// header text — the only place plaintext reappears, in memory,
    /// for the immediate caller's use.
    pub fn open(
        &self,
        account_id: &str,
        platform: &str,
        sealed: &SealedCookies,
    ) -> Result<String, CryptoError> {
        let cipher = Aes256Gcm::new(&self.derived_key(account_id, platform));
        let payload = Payload {
            msg: &sealed.ciphertext,
            aad: account_id.as_bytes(),
        };
        let nonce = Nonce::from_slice(&sealed.nonce);
        let plain = cipher
            .decrypt(nonce, payload)
            .map_err(|error| CryptoError::Aead(error.to_string()))?;
        String::from_utf8(plain).map_err(|error| {
            CryptoError::Aead(format!("the opened cookie set is not UTF-8: {error}"))
        })
    }
}

/// Base64 armors the master key for the vault's string entry (keyring
/// stores text, so the 32 raw bytes travel as their 44-char base64
/// spelling — the read path decodes through [`unarmor_master_key`]).
fn armor_master_key(bytes: &[u8; MASTER_KEY_LEN]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Decodes the vault entry's armored master key back into 32 bytes. A
/// value that is not valid base64, or not exactly 32 decoded bytes, is
/// a corrupted or foreign entry — refused, never silently rotated.
fn unarmor_master_key(armored: &str) -> Result<[u8; MASTER_KEY_LEN], MasterKeyError> {
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(armored.trim())
        .map_err(|_| MasterKeyError::Corrupt {
            found: armored.len(),
            expected: MASTER_KEY_LEN,
        })?;
    decoded
        .try_into()
        .map_err(|bytes: Vec<u8>| MasterKeyError::Corrupt {
            found: bytes.len(),
            expected: MASTER_KEY_LEN,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "sessionid=abc123; ttwid=device-token";

    /// Round-trip: seal → open returns the exact Cookie header.
    #[test]
    fn seal_open_round_trips() {
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("static key");
        let sealed = cipher.seal("acc-1", "douyin", HEADER).expect("seal");
        let opened = cipher.open("acc-1", "douyin", &sealed).expect("open");
        assert_eq!(opened, HEADER);
    }

    /// INV-ACC-02: records are independently encrypted — one record's
    /// key cannot open another's (different salt/AAD), and the same
    /// text sealed twice yields different ciphertexts.
    #[test]
    fn records_are_independently_encrypted() {
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("static key");
        let first = cipher.seal("acc-1", "douyin", HEADER).expect("seal");
        let second = cipher.seal("acc-2", "douyin", HEADER).expect("seal");
        let same_record = cipher.seal("acc-1", "douyin", HEADER).expect("seal again");
        // Fresh nonce per call: identical inputs, different ciphertexts.
        assert_ne!(first.ciphertext, same_record.ciphertext);
        // Cross-record open fails (wrong derived key / AAD).
        assert!(cipher.open("acc-2", "douyin", &first).is_err());
        assert!(cipher.open("acc-1", "douyin", &second).is_err());
        // A different platform derivation does not open it either.
        assert!(cipher.open("acc-1", "tiktok", &first).is_err());
    }

    /// Tampered ciphertext (or a swapped nonce) is rejected, not
    /// silently decrypted to garbage.
    #[test]
    fn tampering_is_rejected() {
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("static key");
        let sealed = cipher.seal("acc-1", "douyin", HEADER).expect("seal");
        let mut tampered = sealed.clone();
        tampered.ciphertext[0] ^= 0x01;
        assert!(cipher.open("acc-1", "douyin", &tampered).is_err());
        let mut swapped_nonce = sealed.clone();
        swapped_nonce.nonce[0] ^= 0x01;
        assert!(cipher.open("acc-1", "douyin", &swapped_nonce).is_err());
    }

    /// The ciphertext never contains the plaintext bytes.
    #[test]
    fn ciphertext_is_not_the_plaintext() {
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("static key");
        let sealed = cipher.seal("acc-1", "douyin", HEADER).expect("seal");
        let as_text = String::from_utf8_lossy(&sealed.ciphertext);
        assert!(!as_text.contains("sessionid"));
        assert!(!as_text.contains("abc123"));
    }

    /// The vault armor round-trips: 32 raw bytes → 44-char base64 → 32
    /// raw bytes. Found live by the dev run (the first read-back treated
    /// the armored text as raw bytes — 44 ≠ 32 — and refused the vault
    /// entry); the vault provider itself stays untested here (machine
    /// state), the armor pair is the pure half.
    #[test]
    fn vault_armor_round_trips() {
        let key: [u8; MASTER_KEY_LEN] = rand::random();
        let armored = armor_master_key(&key);
        assert_eq!(armored.len(), 44, "32 bytes base64 to 44 chars");
        assert_eq!(unarmor_master_key(&armored).expect("decodes"), key);
        // Whitespace-tolerant (an entry copied through a text editor).
        assert_eq!(
            unarmor_master_key(&format!(" {armored}\n")).expect("trims"),
            key
        );
    }

    /// A corrupted or foreign vault entry is refused, never rotated.
    #[test]
    fn vault_armor_rejects_corrupt_entries() {
        assert!(unarmor_master_key("not base64!").is_err());
        // Valid base64, wrong length (16 bytes).
        use base64::Engine as _;
        let short = base64::engine::general_purpose::STANDARD.encode([0u8; 16]);
        assert!(unarmor_master_key(&short).is_err());
    }
}
