//! FR-AC-04 automated scenarios (T 3.1): multi-account management
//! minus the GUI — the same lanes `account_login.rs` drives for M1.
//!
//! * **A1** — same platform, two accounts: each Session seals and
//!   stores under its own record key (HKDF salt = account_id, GCM AAD
//!   = account_id), each decrypts only through its own record
//!   identity — 互不可读 (INV-ACC-02).
//! * **补充** — the DB **file** carries no Cookie plaintext: two
//!   accounts with canary values land through the real login path,
//!   then the database file (and its WAL/SHM siblings — WAL mode
//!   keeps fresh pages out of the main file) is scanned byte-wise
//!   for the canaries and the `name=value` shapes (INV-ACC-01's
//!   at-rest guarantee, file-level).
//! * **并发** — tokio tasks concurrently read+unseal both accounts'
//!   sessions while writers rename labels: every read returns
//!   exactly its account's header (no cross-talk), and the final
//!   labels are values the writers actually wrote.
//!
//! The in-memory store + the static key provider keep the suite off
//! the real database and the real OS credential vault (vault access
//! from a test would pollute machine state).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::complete_login;
use lumicatch_lib::account::session::SessionStatus;
use lumicatch_lib::account::store::AccountStore;

/// One account's cookie pairs — distinctive per-account values so a
/// cross-account leak (wrong row, wrong key) fails the exact-match
/// assertions instead of passing by accident.
fn account_cookies(marker: &str) -> KeyCookies {
    KeyCookies::from_pairs(vec![
        ("sessionid".to_owned(), format!("CANARY-{marker}-session")),
        (
            "sessionid_ss".to_owned(),
            format!("CANARY-{marker}-session-ss"),
        ),
        ("ttwid".to_owned(), format!("CANARY-{marker}-ttwid")),
    ])
}

/// The Cookie header the pairs seal into (whitelist order).
fn account_header(marker: &str) -> String {
    account_cookies(marker).to_cookie_header()
}

/// Lands two same-platform accounts through the real login path and
/// returns their ids.
fn land_two_accounts(store: &AccountStore, cipher: &AccountCipher) -> (String, String) {
    let first = complete_login(store, cipher, "douyin", "douyin", &account_cookies("A"))
        .expect("the first login lands");
    let second = complete_login(store, cipher, "douyin", "douyin", &account_cookies("B"))
        .expect("the second login lands");
    assert_ne!(first, second, "each account gets its own UUID");
    (first, second)
}

/// A throwaway directory removed on drop (the file-scan test's home).
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("lumicatch-t31-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("the temp directory is created");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------
// FR-AC-04-A1
// ---------------------------------------------------------------------------

/// A1 [自动]: 同平台登录 2 个账号 → 存取时各 Session 独立解密，互不可读
/// (INV-ACC-02)。The rows coexist; each sealed set opens only through
/// its own record identity (account_id salt + GCM AAD), so one
/// account's ciphertext is unreadable as the other's session.
#[test]
fn fr_ac_04_a1_two_same_platform_accounts_decrypt_independently() {
    let store = AccountStore::open_in_memory().expect("the store opens");
    let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
    let (first, second) = land_two_accounts(&store, &cipher);

    // 并存: both rows list, both `active` on `douyin`. Two landings
    // within the same second share `created_at`, so the order between
    // them is the UUID tiebreak — the assertion is the coexistence,
    // not which same-second row lists first.
    let rows = store.list().expect("the rows list");
    assert_eq!(rows.len(), 2, "same-platform accounts coexist");
    let listed: Vec<&str> = rows.iter().map(|row| row.account_id.as_str()).collect();
    assert!(listed.contains(&first.as_str()));
    assert!(listed.contains(&second.as_str()));
    assert!(rows
        .iter()
        .all(|row| { row.platform == "douyin" && row.status == SessionStatus::Active }));

    // 各自独立解密: each sealed set opens through its own id.
    let sealed_first = store
        .sealed_cookies(&first)
        .expect("the row reads")
        .expect("the row exists");
    let sealed_second = store
        .sealed_cookies(&second)
        .expect("the row reads")
        .expect("the row exists");
    assert_eq!(
        cipher
            .open(&first, "douyin", &sealed_first)
            .expect("a opens a"),
        account_header("A")
    );
    assert_eq!(
        cipher
            .open(&second, "douyin", &sealed_second)
            .expect("b opens b"),
        account_header("B")
    );

    // 互不可读: the cross-identity opens fail (wrong HKDF salt / AAD),
    // and neither ciphertext carries the other's plaintext values.
    assert!(cipher.open(&second, "douyin", &sealed_first).is_err());
    assert!(cipher.open(&first, "douyin", &sealed_second).is_err());
    let first_text = String::from_utf8_lossy(&sealed_first.ciphertext);
    assert!(!first_text.contains("CANARY-B"));
    let second_text = String::from_utf8_lossy(&sealed_second.ciphertext);
    assert!(!second_text.contains("CANARY-A"));
}

// ---------------------------------------------------------------------------
// 补充: the DB file carries no plaintext
// ---------------------------------------------------------------------------

/// 补充 [自动]: DB 文件中 Cookie 字段非明文 — two accounts with canary
/// values land on a **file-backed** database through the real login
/// path; the file bytes (main db plus its `-wal`/`-shm` siblings —
/// WAL mode keeps the freshest pages in the side files) contain none
/// of the cookie canaries and no `name=value` shapes (INV-ACC-01 at
/// the file level, INV-ACC-02's per-record keys making it so).
#[test]
fn db_file_bytes_carry_no_cookie_plaintext() {
    let temp = TempDir::new("dbscan");
    let db_path = temp.path().join("accounts.db");
    let store = AccountStore::open(&db_path).expect("the file store opens");
    let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
    land_two_accounts(&store, &cipher);

    // Scan every file the database may have written (WAL + SHM
    // included — the canaries may live in the WAL pages only).
    let mut bytes: Vec<u8> = Vec::new();
    for sibling in ["accounts.db", "accounts.db-wal", "accounts.db-shm"] {
        let path = temp.path().join(sibling);
        if path.exists() {
            bytes.extend(std::fs::read(&path).expect("the database file reads"));
        }
    }
    assert!(!bytes.is_empty(), "the scan covers a real database file");
    let scanned = String::from_utf8_lossy(&bytes);

    // (a) none of the cookie canaries appear as plaintext.
    for canary in [
        "CANARY-A-session",
        "CANARY-A-session-ss",
        "CANARY-A-ttwid",
        "CANARY-B-session",
        "CANARY-B-session-ss",
        "CANARY-B-ttwid",
    ] {
        assert!(
            !scanned.contains(canary),
            "the database file must not carry the cookie plaintext {canary:?}"
        );
    }
    // (b) no `name=value` cookie shape survived (whitelisted key
    // *names* may appear bare in code paths, never with a value).
    for shape in ["sessionid=", "sessionid_ss=", "ttwid="] {
        assert!(
            !scanned.contains(shape),
            "the database file must not carry a {shape}… shape"
        );
    }
}

// ---------------------------------------------------------------------------
// 并发存取
// ---------------------------------------------------------------------------

/// 并发 [自动]: tokio tasks concurrently unseal both accounts' sessions
/// (blocking reads, the IPC convention) while label writers rewrite
/// rows in parallel — every read returns exactly its account's header
/// (no cross-account session bleed), and the final labels are values
/// the writers wrote (no lost-row corruption).
#[tokio::test]
async fn concurrent_session_access_stays_account_isolated() {
    let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
    let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher"));
    let (first, second) = land_two_accounts(&store, &cipher);

    // The per-account truth every concurrent read must reproduce.
    let mut expected = HashMap::new();
    expected.insert(first.clone(), account_header("A"));
    expected.insert(second.clone(), account_header("B"));

    // 8 reader tasks × interleaved reads of both accounts (the
    // unsealing path T 3.4's adapters will drive).
    let mut readers = Vec::new();
    for _ in 0..8 {
        let store = Arc::clone(&store);
        let cipher = Arc::clone(&cipher);
        let ids = vec![first.clone(), second.clone()];
        let expected = expected.clone();
        readers.push(tokio::task::spawn_blocking(move || {
            for _round in 0..25 {
                for id in &ids {
                    let sealed = store.sealed_cookies(id).expect("read").expect("row");
                    let opened = cipher.open(id, "douyin", &sealed).expect("open");
                    assert_eq!(
                        opened, expected[id],
                        "a concurrent read must return exactly its account's session"
                    );
                }
            }
        }));
    }

    // 2 writer tasks renaming labels throughout (the H1 row edit under
    // concurrency — reads and writes share the connection's mutex).
    let mut writers = Vec::new();
    for writer_index in 0..2 {
        let store = Arc::clone(&store);
        let id = if writer_index == 0 {
            first.clone()
        } else {
            second.clone()
        };
        writers.push(tokio::task::spawn_blocking(move || {
            let mut written = Vec::new();
            for round in 0..25 {
                let label = format!("并发标签-{writer_index}-{round}");
                store.rename_label(&id, &label).expect("rename");
                written.push(label);
            }
            written
        }));
    }

    for reader in readers {
        reader.await.expect("the reader task joins");
    }
    let mut written: Vec<Vec<String>> = Vec::new();
    for writer in writers {
        written.push(writer.await.expect("the writer task joins"));
    }

    // The store stayed consistent: both accounts, labels the writers
    // actually wrote (last-write-wins per account, no corruption).
    let rows = store.list().expect("the rows list");
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row.platform, "douyin");
        assert!(row.status == SessionStatus::Active);
        if row.account_id == first {
            assert!(
                written[0].contains(&row.label),
                "the label is one of the writes"
            );
        } else {
            assert_eq!(row.account_id, second);
            assert!(
                written[1].contains(&row.label),
                "the label is one of the writes"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// T 6.3 / FR-MD-03 — the KeyProvider seam's injection contract (the
// mobile key-store path's offline pin, R7)
// ---------------------------------------------------------------------------

/// The injection point's contract, mock-provider half one:
/// `AccountService::init_with_provider` builds the whole service over
/// the injected provider's master key — two services over two different
/// providers cannot read each other's records (the service-level
/// spelling of the crypto suite's cross-key pin, proving the *selection*
/// really flows through the seam and not some platform default).
#[test]
fn t63_the_injected_provider_decides_the_master_key() {
    use lumicatch_lib::account::crypto::StaticKeyProvider;
    use lumicatch_lib::account::AccountService;

    let first_dir = TempDir::new("md63-a");
    let second_dir = TempDir::new("md63-b");
    let provider_a = StaticKeyProvider::labelled([1u8; 32], "vault-a");
    let provider_b = StaticKeyProvider::labelled([9u8; 32], "vault-b");

    let service_a = AccountService::init_with_provider(
        &first_dir.path().join("lumicatch.db"),
        Box::new(provider_a),
    )
    .expect("the service builds over provider A");
    let service_b = AccountService::init_with_provider(
        &second_dir.path().join("lumicatch.db"),
        Box::new(provider_b),
    )
    .expect("the service builds over provider B");

    // Each service lands a login under its own provider and reads it
    // back through its own cipher — the injected key is load-bearing.
    let first = complete_login(
        &service_a.store,
        &service_a.cipher,
        "douyin",
        "douyin",
        &account_cookies("A"),
    )
    .expect("the login lands under A");
    let sealed = service_a
        .store
        .sealed_cookies(&first)
        .expect("the record reads back")
        .expect("the login landed a row");
    assert_eq!(
        service_a
            .cipher
            .open(&first, "douyin", &sealed)
            .expect("A opens its own record"),
        account_header("A")
    );
    // B's cipher cannot open A's record: the master keys differ because
    // the injected providers differ (the seam's selection authority).
    assert!(
        service_b.cipher.open(&first, "douyin", &sealed).is_err(),
        "the other provider's key cannot read the record"
    );
}

/// The injection point's contract, mock-provider half two (the mobile
/// pre-PoC truth): a provider answering the `Vault` error — exactly what
/// the keyring provider's construction does on a store-less platform
/// (keyring 4.2 has no Android store, T 6.2's finding) — degrades the
/// account surface readably: `init_with_provider` errors, nothing else
/// runs, no panic, no fallback key. This is the offline pin of the
/// mobile arm's current behavior; the real Keystore PoC is the
/// device-window item.
#[test]
fn t63_a_failing_provider_degrades_readably_never_falls_back() {
    use lumicatch_lib::account::crypto::{KeyProvider, MasterKeyError};
    use lumicatch_lib::account::login::LoginError;
    use lumicatch_lib::account::AccountService;

    struct VaultlessProvider;
    impl KeyProvider for VaultlessProvider {
        fn master_key(&self) -> Result<[u8; 32], MasterKeyError> {
            Err(MasterKeyError::Vault(
                "the OS credential vault is unavailable (the store-less \
                 platform's stand-in)"
                    .to_owned(),
            ))
        }
        fn describe(&self) -> String {
            "mock/vaultless".to_owned()
        }
    }

    let dir = TempDir::new("md63-vault");
    let outcome = AccountService::init_with_provider(
        &dir.path().join("lumicatch.db"),
        Box::new(VaultlessProvider),
    );
    let LoginError::MasterKey(error) = outcome
        .err()
        .expect("the vaultless provider degrades the account surface")
    else {
        panic!("the degradation must be the master-key arm's error");
    };
    assert!(
        error
            .to_string()
            .contains("the OS credential vault is unavailable"),
        "the degradation is the readable vault error: {error}"
    );
}
