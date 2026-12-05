//! IPC-level tests for the account management commands (T 3.1 /
//! FR-AC-04; T 3.2 / FR-AC-02's paste command): the
//! `rename_account_label` / `preview_delete_account` / `delete_account`
//! trio and `paste_cookie` driven by direct call against tauri's mock
//! runtime (the `ipc_*` suites' pattern — no WebView involved), over
//! a scripted task-binding source (the A2 seam's stand-in until T
//! 3.4's binding column) and a scripted session probe (the paste
//! flow's 验证 stand-in).
//!
//! Pinned here:
//!
//! * the **rename** DTO — the trimmed label round-trip (H1), and the
//!   invalid-label refusal's stable code;
//! * the **delete preview** DTO — the account plus the affected-task
//!   list (A2's 提示受影响任务);
//! * the **delete** outcome — the unbind count, the row's removal, and
//!   the not-found code on retry (A2's 确认后解绑);
//! * the **paste** DTO — the landed card plus the ignored-lines note
//!   (A1), and every distinct refusal code (A2's missing-fields
//!   refusal included — nothing stored on any refusal);
//! * the **list** DTO — the card projection over the async command
//!   (T 3.1's 挂账 fix: the read runs on a blocking task);
//! * the **degraded** surface — no managed service answers
//!   `account_unavailable` and an empty list, never a panic.
//!
//! The in-memory store + the static key provider keep the suite off
//! the real database and the real OS credential vault.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::complete_login;
use lumicatch_lib::account::probe::{ProbeError, ProbeOutcome, SessionProbe};
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::{
    AccountBindingError, AccountBindings, AccountService, BoundTaskRef, SessionStatus,
};
use lumicatch_lib::ui::account::{
    delete_account, list_accounts, paste_cookie, preview_delete_account, relogin_account,
    rename_account_label,
};
use tauri::Manager;

/// A scripted binding source: one bound task, an unbind call counter
/// shared with the harness (the assertions read it).
struct ScriptedBindings {
    tasks: Vec<BoundTaskRef>,
    unbound: Arc<AtomicUsize>,
}

impl AccountBindings for ScriptedBindings {
    fn bound_tasks(&self, _account_id: &str) -> Result<Vec<BoundTaskRef>, AccountBindingError> {
        Ok(self.tasks.clone())
    }

    fn unbind(&self, _account_id: &str) -> Result<usize, AccountBindingError> {
        self.unbound.fetch_add(1, Ordering::SeqCst);
        Ok(self.tasks.len())
    }
}

/// A scripted session probe: one fixed answer every call (the paste
/// flow's 验证 seam — valid / invalid / unverifiable).
struct ScriptedProbe {
    answer: Result<ProbeOutcome, ProbeError>,
}

#[async_trait]
impl SessionProbe for ScriptedProbe {
    async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
        self.answer.clone()
    }
}

/// The harness: one mock app managing an in-memory account service
/// with the scripted bindings and probe, plus one landed `douyin`
/// account.
struct Harness {
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<AccountStore>,
    account_id: String,
    unbind_calls: Arc<AtomicUsize>,
}

impl Harness {
    fn with_bindings(tasks: Vec<BoundTaskRef>) -> Self {
        Self::with_parts(tasks, Ok(ProbeOutcome::Valid))
    }

    /// The full harness: scripted bindings plus a scripted probe
    /// answer (the paste scenarios' 验证 injection).
    fn with_parts(
        tasks: Vec<BoundTaskRef>,
        probe_answer: Result<ProbeOutcome, ProbeError>,
    ) -> Self {
        let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let unbind_calls = Arc::new(AtomicUsize::new(0));
        let bindings = Arc::new(ScriptedBindings {
            tasks,
            unbound: Arc::clone(&unbind_calls),
        });
        let service = AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::clone(&bindings) as Arc<dyn AccountBindings>,
            Arc::new(ScriptedProbe {
                answer: probe_answer,
            }) as Arc<dyn SessionProbe>,
        );
        let cookies = KeyCookies::from_pairs(vec![
            ("sessionid".to_owned(), "ipc-a-session".to_owned()),
            ("ttwid".to_owned(), "ipc-a-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
        let app = tauri::test::mock_app();
        app.manage(Some(Arc::new(service)));
        Self {
            app,
            store,
            account_id,
            unbind_calls,
        }
    }

    fn handle(&self) -> tauri::AppHandle<tauri::test::MockRuntime> {
        self.app.handle().clone()
    }
}

/// The list DTO carries the full card projection (identity, status,
/// audit triple) and no session material — serialized shape included.
/// The command is async (T 3.1's 挂账 fix) — the read lands through a
/// blocking task under the mock runtime.
#[test]
fn ipc_list_accounts_returns_the_card_projection() {
    let harness = Harness::with_bindings(Vec::new());
    let records = tauri::async_runtime::block_on(list_accounts(harness.handle()));
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.account_id, harness.account_id);
    assert_eq!(record.platform, "douyin");
    assert_eq!(record.label, "douyin");
    assert_eq!(record.status, SessionStatus::Active);
    assert!(record.created_at.ends_with('Z'));
    assert!(record.last_validated_at.is_some());
    assert_eq!(record.last_used_at, None);
    // The wire shape: the status serializes as the snake_case code the
    // page's i18n keys pin.
    let wire = serde_json::to_value(record).expect("serializes");
    assert_eq!(wire["status"], serde_json::json!("active"));
    assert!(wire.get("cookie_ciphertext").is_none());
}

/// H1 through the IPC: the rename command trims, writes, and returns
/// the updated card; an invalid label answers its stable code.
#[test]
fn ipc_rename_account_label_round_trips() {
    let harness = Harness::with_bindings(Vec::new());
    let handle = harness.handle();
    let renamed = tauri::async_runtime::block_on(rename_account_label(
        handle.clone(),
        harness.account_id.clone(),
        "  工作号 ".to_owned(),
    ))
    .expect("the rename succeeds");
    assert_eq!(renamed.label, "工作号");
    assert_eq!(renamed.platform, "douyin");

    // The row behind the DTO.
    let rows = tauri::async_runtime::block_on(list_accounts(handle.clone()));
    assert_eq!(rows[0].label, "工作号");

    // An invalid label refuses with its own code (no write happened).
    let invalid = tauri::async_runtime::block_on(rename_account_label(
        handle.clone(),
        harness.account_id.clone(),
        "   ".to_owned(),
    ))
    .expect_err("the empty label is refused");
    assert_eq!(invalid.code, "account_label_invalid");
    let unknown = tauri::async_runtime::block_on(rename_account_label(
        handle,
        "no-such-account".to_owned(),
        "标签".to_owned(),
    ))
    .expect_err("the unknown id is refused");
    assert_eq!(unknown.code, "account_not_found");
    assert_eq!(
        tauri::async_runtime::block_on(list_accounts(harness.handle()))[0].label,
        "工作号"
    );
}

/// FR-AC-04-A2 through the IPC: the preview carries the affected-task
/// list; the delete unbinds (the seam ran), removes the row, and the
/// retry answers not-found.
#[test]
fn ipc_delete_account_previews_unbinds_and_removes() {
    let harness = Harness::with_bindings(vec![BoundTaskRef {
        task_id: 7,
        display_name: Some("每天备份这个作者".to_owned()),
    }]);
    let handle = harness.handle();

    // 提示受影响任务: the preview's DTO.
    let preview = tauri::async_runtime::block_on(preview_delete_account(
        handle.clone(),
        harness.account_id.clone(),
    ))
    .expect("the preview succeeds");
    assert_eq!(preview.account.account_id, harness.account_id);
    assert_eq!(preview.bound_tasks.len(), 1);
    assert_eq!(preview.bound_tasks[0].task_id, 7);
    assert_eq!(
        preview.bound_tasks[0].display_name.as_deref(),
        Some("每天备份这个作者")
    );

    // 确认后解绑: the delete runs the unbind then removes the row.
    let outcome =
        tauri::async_runtime::block_on(delete_account(handle.clone(), harness.account_id.clone()))
            .expect("the delete succeeds");
    assert_eq!(outcome.account_id, harness.account_id);
    assert_eq!(outcome.unbound_tasks, 1, "the bound task was unbound");
    assert_eq!(
        harness.unbind_calls.load(Ordering::SeqCst),
        1,
        "the binding seam ran exactly once"
    );
    assert_eq!(harness.store.count().expect("count"), 0);
    assert!(tauri::async_runtime::block_on(list_accounts(handle.clone())).is_empty());

    // The retry answers the not-found code.
    let retry = tauri::async_runtime::block_on(delete_account(handle, harness.account_id.clone()))
        .expect_err("the account is gone");
    assert_eq!(retry.code, "account_not_found");
}

/// The degraded surface (the vault or store could not start): the
/// management trio answers `account_unavailable` and the list is
/// empty — never a panic.
#[test]
fn ipc_degraded_service_answers_unavailable() {
    let app = tauri::test::mock_app();
    app.manage(Option::<Arc<AccountService>>::None);
    let handle = app.handle().clone();
    assert!(tauri::async_runtime::block_on(list_accounts(handle.clone())).is_empty());

    let rename = tauri::async_runtime::block_on(rename_account_label(
        handle.clone(),
        "any".to_owned(),
        "标签".to_owned(),
    ))
    .expect_err("the degraded surface refuses");
    assert_eq!(rename.code, "account_unavailable");
    let preview =
        tauri::async_runtime::block_on(preview_delete_account(handle.clone(), "any".to_owned()))
            .expect_err("the degraded surface refuses");
    assert_eq!(preview.code, "account_unavailable");
    let delete = tauri::async_runtime::block_on(delete_account(handle.clone(), "any".to_owned()))
        .expect_err("the degraded surface refuses");
    assert_eq!(delete.code, "account_unavailable");
    let paste = tauri::async_runtime::block_on(paste_cookie(handle, "sessionid=abc".to_owned()))
        .expect_err("the degraded surface refuses");
    assert_eq!(paste.code, "account_unavailable");
}

// ---------------------------------------------------------------------------
// The paste-Cookie command (T 3.2 / FR-AC-02)
// ---------------------------------------------------------------------------

/// A realistic pasted request header (the F12 copy shape).
const PASTED_HEADER: &str =
    "Cookie: sessionid=paste-a-session; sessionid_ss=paste-a-ss; ttwid=paste-a-ttwid; odin_tt=paste-a-odin";

/// FR-AC-02-A1 through the IPC: a legal header over a valid probe
/// lands one new `active` account (the card DTO) with the audit
/// triple, and the ignored-lines note rides the outcome.
#[test]
fn ipc_paste_cookie_lands_the_card() {
    let harness = Harness::with_bindings(Vec::new());
    let handle = harness.handle();
    let before = harness.store.count().expect("count");
    let result = tauri::async_runtime::block_on(paste_cookie(
        handle,
        "Accept: text/html\r\nCookie: sessionid=paste-b; ttwid=paste-b-ttwid\r\nSet-Cookie: junk"
            .to_owned(),
    ))
    .expect("the paste lands");
    assert_eq!(harness.store.count().expect("count"), before + 1);
    assert_eq!(result.account.status, SessionStatus::Active);
    assert_eq!(result.account.platform, "douyin");
    assert!(result.account.last_validated_at.is_some());
    assert_eq!(
        result.skipped_lines, 2,
        "the Accept and Set-Cookie lines are ignored and reported"
    );
    // The landed row's ciphertext is not the pasted plaintext.
    let sealed = harness
        .store
        .sealed_cookies(&result.account.account_id)
        .expect("read")
        .expect("row");
    assert!(!String::from_utf8_lossy(&sealed.ciphertext).contains("paste-b"));
}

/// FR-AC-02-A2 through the IPC: a paste without the login markers
/// refuses with the missing-fields code and stores nothing — the
/// refusal is distinct from every other failure code.
#[test]
fn ipc_paste_cookie_refuses_missing_keys_without_storing() {
    let harness = Harness::with_bindings(Vec::new());
    let handle = harness.handle();
    let before = harness.store.count().expect("count");
    let refusal = tauri::async_runtime::block_on(paste_cookie(
        handle,
        "ttwid=device-only; odin_tt=odin".to_owned(),
    ))
    .expect_err("the missing markers refuse");
    assert_eq!(refusal.code, "account_paste_missing_keys");
    assert_eq!(harness.store.count().expect("count"), before);
}

/// The paste's distinct refusal codes: empty, unparseable, and the
/// probe's invalid and unverifiable answers — each its own code, and
/// none of them storing anything.
#[test]
fn ipc_paste_cookie_refusals_are_distinguishable() {
    // Empty text.
    let harness = Harness::with_bindings(Vec::new());
    let refusal = tauri::async_runtime::block_on(paste_cookie(harness.handle(), "   ".to_owned()))
        .expect_err("the empty paste refuses");
    assert_eq!(refusal.code, "account_paste_empty");

    // No parseable pair.
    let harness = Harness::with_bindings(Vec::new());
    let refusal =
        tauri::async_runtime::block_on(paste_cookie(harness.handle(), "hello world".to_owned()))
            .expect_err("the unparseable paste refuses");
    assert_eq!(refusal.code, "account_paste_unparseable");

    // The probe answers login-required: the specific invalid-session
    // refusal (验证失败不入库).
    let harness = Harness::with_parts(Vec::new(), Ok(ProbeOutcome::LoginRequired));
    let before = harness.store.count().expect("count");
    let refusal =
        tauri::async_runtime::block_on(paste_cookie(harness.handle(), PASTED_HEADER.to_owned()))
            .expect_err("the invalid session refuses");
    assert_eq!(refusal.code, "account_paste_invalid");
    assert_eq!(harness.store.count().expect("count"), before);

    // The probe cannot verify (network): the unverifiable refusal.
    let harness = Harness::with_parts(
        Vec::new(),
        Err(ProbeError::Network(
            "the scripted probe is offline".to_owned(),
        )),
    );
    let before = harness.store.count().expect("count");
    let refusal =
        tauri::async_runtime::block_on(paste_cookie(harness.handle(), PASTED_HEADER.to_owned()))
            .expect_err("the unverifiable probe refuses");
    assert_eq!(refusal.code, "account_paste_unverifiable");
    assert_eq!(harness.store.count().expect("count"), before);
}

// ---------------------------------------------------------------------------
// FR-AC-06-A2 — the re-login entry's guard (the IPC level)
// ---------------------------------------------------------------------------

/// The re-login entry's wrong-state guard: a row that is not expired
/// refuses with `account_relogin_invalid` (the 添加 lane is the
/// new-row flow) and an unknown id with `account_not_found` — neither
/// opens a window nor touches the row. The recovery landing itself is
/// `login`'s suite (the mock runtime cannot host a WebView window, so
/// the IPC test pins the guard that runs before any window exists).
#[test]
fn ipc_relogin_account_refuses_rows_that_are_not_expired() {
    // An active row: the guard refuses.
    let harness = Harness::with_bindings(Vec::new());
    let handle = harness.handle();
    let refusal =
        tauri::async_runtime::block_on(relogin_account(handle, harness.account_id.clone()))
            .expect_err("an active row refuses the re-login entry");
    assert_eq!(refusal.code, "account_relogin_invalid");
    assert_eq!(
        harness
            .store
            .get(&harness.account_id)
            .expect("get")
            .expect("row")
            .status,
        SessionStatus::Active,
        "the refusal leaves the row untouched"
    );

    // An unknown id: the not-found refusal.
    let harness = Harness::with_bindings(Vec::new());
    let refusal = tauri::async_runtime::block_on(relogin_account(
        harness.handle(),
        "no-such-account".to_owned(),
    ))
    .expect_err("an unknown id refuses the re-login entry");
    assert_eq!(refusal.code, "account_not_found");
}
