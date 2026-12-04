//! IPC-level tests for the account management commands (T 3.1 /
//! FR-AC-04): the `rename_account_label` / `preview_delete_account` /
//! `delete_account` trio driven by direct call against tauri's mock
//! runtime (the `ipc_*` suites' pattern — no WebView involved), over
//! a scripted task-binding source (the A2 seam's stand-in until T
//! 3.4's binding column).
//!
//! Pinned here:
//!
//! * the **rename** DTO — the trimmed label round-trip (H1), and the
//!   invalid-label refusal's stable code;
//! * the **delete preview** DTO — the account plus the affected-task
//!   list (A2's 提示受影响任务);
//! * the **delete** outcome — the unbind count, the row's removal, and
//!   the not-found code on retry (A2's 确认后解绑);
//! * the **degraded** surface — no managed service answers
//!   `account_unavailable` and an empty list, never a panic.
//!
//! The in-memory store + the static key provider keep the suite off
//! the real database and the real OS credential vault.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::complete_login;
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::{
    AccountBindingError, AccountBindings, AccountService, BoundTaskRef, SessionStatus,
};
use lumicatch_lib::ui::account::{
    delete_account, list_accounts, preview_delete_account, rename_account_label,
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

/// The harness: one mock app managing an in-memory account service
/// with the scripted bindings, plus one landed `douyin` account.
struct Harness {
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<AccountStore>,
    account_id: String,
    unbind_calls: Arc<AtomicUsize>,
}

impl Harness {
    fn with_bindings(tasks: Vec<BoundTaskRef>) -> Self {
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
#[test]
fn ipc_list_accounts_returns_the_card_projection() {
    let harness = Harness::with_bindings(Vec::new());
    let records = list_accounts(harness.handle());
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
    let rows = list_accounts(handle.clone());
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
    assert_eq!(list_accounts(harness.handle())[0].label, "工作号");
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
    assert!(list_accounts(handle.clone()).is_empty());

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
    assert!(list_accounts(handle.clone()).is_empty());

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
    let delete = tauri::async_runtime::block_on(delete_account(handle, "any".to_owned()))
        .expect_err("the degraded surface refuses");
    assert_eq!(delete.code, "account_unavailable");
}
