//! IPC commands for the account surface (T 1.9 / FR-AC-01; T 3.1 /
//! FR-AC-04; T 3.2 / FR-AC-02; T 4.8 / FR-AC-03).
//!
//! Thin forwarding only: [`open_login_window`] opens the independent
//! WebView login window and runs the J4 flow (detect → seal → store →
//! close, or abort); [`list_accounts`] reads the account rows for the
//! accounts page's card list; [`paste_cookie`] runs the J4 paste
//! variant (parse → validate → land, FR-AC-02); [`import_cookies_txt`]
//! runs the J4 cookies.txt variant through the same tail (FR-AC-03);
//! T 3.1 adds the
//! management trio — [`rename_account_label`] (H1's inline edit),
//! [`preview_delete_account`] (IA-05's confirmation data), and
//! [`delete_account`] (A2's unbind-then-remove). State transitions
//! reach the page as `account_state_changed` events — never modals.
//!
//! The heavy work stays behind the account context: the command layer
//! only wires the managed [`AccountService`] into the use cases and
//! maps failures onto a stable code (the page renders its own copy
//! for each code, outside the platform `errors.*` vocabulary which
//! stays one-to-one with the pipeline's codes). The store access
//! follows the storage layer's convention — single-row SQLite work on
//! a blocking task, never the async worker or the render thread
//! (`list_accounts` included: the T 3.1 挂账, now async + blocking
//! like the rest of the commands).
//!
//! **No session material crosses this boundary** (INV-ACC-01): every
//! DTO carries identity, status, and audit facts only — the paste's
//! `text` argument travels command-ward and never echoes back.

use std::sync::Arc;

use serde::Serialize;
use tauri::{Manager, Runtime};

use crate::account::{
    AccountRecord, AccountService, CookiesTxtError, CookiesTxtOutcome, CookiesTxtParseError,
    DeleteOutcome, DeletePreview, LoginError, ManageError, PasteLoginError, PasteParseError,
};

/// The account command error: a stable page-facing code plus the
/// log-side message (the accounts page renders its own copy per code;
/// the code namespace is the account page's, not the platform
/// `errors.*` vocabulary).
#[derive(Debug, Serialize)]
pub struct AccountCommandError {
    /// The stable code: `account_window_failed` (M1's login window),
    /// `account_unavailable` (the service did not start),
    /// `account_not_found`, `account_label_invalid`,
    /// `account_task_failed` (a management task did not complete),
    /// `account_delete_failed`, `account_relogin_invalid` (the
    /// re-login entry's wrong-state refusal), or the paste family —
    /// `account_paste_empty` / `account_paste_unparseable` /
    /// `account_paste_missing_keys` / `account_paste_invalid` /
    /// `account_paste_unverifiable` / `account_paste_failed`.
    /// T 4.8 adds the cookies.txt family — `account_cookies_txt_empty` /
    /// `account_cookies_txt_not_netscape` / `account_cookies_txt_no_platform` /
    /// `account_cookies_txt_missing_keys` / `account_cookies_txt_invalid` /
    /// `account_cookies_txt_unverifiable` / `account_cookies_txt_failed`.
    pub code: &'static str,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
    /// The 1-based line numbers a cookies.txt format refusal names
    /// (FR-AC-03: the specific reason — "line N is malformed"). Absent
    /// for every other refusal; the field is additive, so an older
    /// renderer that ignores it loses nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<usize>>,
}

impl From<LoginError> for AccountCommandError {
    fn from(error: LoginError) -> Self {
        Self {
            code: "account_window_failed",
            message: error.to_string(),
            lines: None,
        }
    }
}

impl From<ManageError> for AccountCommandError {
    fn from(error: ManageError) -> Self {
        match error {
            ManageError::NotFound { account_id } => Self {
                code: "account_not_found",
                message: format!("no account with id {account_id}"),
                lines: None,
            },
            ManageError::InvalidLabel { reason } => Self {
                code: "account_label_invalid",
                message: format!("the label is invalid: {reason}"),
                lines: None,
            },
            ManageError::Store(source) => Self {
                code: "account_delete_failed",
                message: source.to_string(),
                lines: None,
            },
            ManageError::Binding(source) => Self {
                code: "account_delete_failed",
                message: source.to_string(),
                lines: None,
            },
        }
    }
}

impl From<PasteLoginError> for AccountCommandError {
    fn from(error: PasteLoginError) -> Self {
        match error {
            // FR-AC-02's distinct refusals — the page renders a copy
            // per code (A2's missing-fields copy names the fields).
            PasteLoginError::Parse(PasteParseError::Empty) => Self {
                code: "account_paste_empty",
                message: "nothing was pasted".to_owned(),
                lines: None,
            },
            PasteLoginError::Parse(PasteParseError::NoPairs) => Self {
                code: "account_paste_unparseable",
                message: "no parseable cookie pair found".to_owned(),
                lines: None,
            },
            PasteLoginError::Parse(PasteParseError::MissingLoginKeys { missing }) => Self {
                code: "account_paste_missing_keys",
                // Field names only (the whitelist fixes them) — never
                // values (INV-ACC-01).
                message: format!("missing key cookie fields: {missing:?}"),
                lines: None,
            },
            PasteLoginError::InvalidSession => Self {
                code: "account_paste_invalid",
                message: "the pasted cookies failed validation".to_owned(),
                lines: None,
            },
            PasteLoginError::Unverifiable(source) => Self {
                code: "account_paste_unverifiable",
                message: source.to_string(),
                lines: None,
            },
            PasteLoginError::Landing(source) => Self {
                code: "account_paste_failed",
                message: source.to_string(),
                lines: None,
            },
        }
    }
}

impl AccountCommandError {
    /// The account surface's degraded-startup error (the vault or the
    /// store could not start — see `app::init_account_state`).
    fn unavailable() -> Self {
        Self {
            code: "account_unavailable",
            message: "the account service did not start (vault or store unavailable)".to_owned(),
            lines: None,
        }
    }
}

/// The managed service behind the account commands, or the degraded
/// marker when startup could not open it (the commands' shared
/// preflight).
fn service<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<Arc<AccountService>, AccountCommandError> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    service.ok_or_else(AccountCommandError::unavailable)
}

/// Runs one management use case on a blocking task (the storage
/// layer's convention — single-row SQLite work off the async worker)
/// and maps the outcome onto the command result.
async fn run_manage<T, R, F>(
    app: tauri::AppHandle<R>,
    operation: F,
) -> Result<T, AccountCommandError>
where
    R: Runtime,
    F: FnOnce(&AccountService) -> Result<T, ManageError> + Send + 'static,
    T: Send + 'static,
{
    let service = service(&app)?;
    tauri::async_runtime::spawn_blocking(move || operation(&service))
        .await
        .map_err(|error| AccountCommandError {
            code: "account_task_failed",
            message: error.to_string(),
            lines: None,
        })?
        .map_err(AccountCommandError::from)
}

/// Opens the independent WebView login window (J4 step 1): the douyin
/// login page in its own window — never inside the main window — with
/// the login flow (cookie polling → seal → store → close) running
/// alongside it. The command returns once the window is up; outcomes
/// arrive as `account_state_changed` events.
///
/// **Async by the Windows rule** (UX-R1-04's first root cause): a
/// Tauri v2 **synchronous** command executes on the main thread, and
/// `WebviewWindowBuilder::build` from the main thread is the
/// documented Windows deadlock/non-loading trap
/// (`WebviewWindowBuilder`'s "Known issues": use `async` commands and
/// separate threads when creating windows) — the observed shape was
/// the window stuck on `about:blank` with the External URL never
/// loading. The async command runs on the async runtime, so the
/// builder's event-loop round-trip completes and the window's initial
/// navigation commits (the `relogin_account` entry was already async
/// for its guard read — same shape).
#[tauri::command]
pub async fn open_login_window<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<(), AccountCommandError> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    let Some(service) = service else {
        return Err(AccountCommandError::unavailable());
    };
    crate::account::login::start_login_window(
        &app,
        Arc::clone(&service.store),
        Arc::clone(&service.cipher),
    )
    .map_err(AccountCommandError::from)
}

/// Every account row, newest first — the accounts page's card list
/// (multi-account since T 3.1: same-platform rows coexist). The DTO
/// carries identity, status, and the audit triple only — no session
/// material.
///
/// T 3.1's 挂账 fix: the command is now async and the single-row
/// SQLite read runs on a blocking task (a Tauri v2 sync command
/// executes on the main thread — the module's own "never the render
/// thread" rule). The degraded semantics stay M1's: a store failure
/// logs and answers an empty list, never a panic.
#[tauri::command]
pub async fn list_accounts<R: Runtime>(app: tauri::AppHandle<R>) -> Vec<AccountRecord> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    let Some(service) = service else {
        return Vec::new();
    };
    let joined = tauri::async_runtime::spawn_blocking(move || service.store.list()).await;
    match joined {
        Ok(Ok(records)) => records,
        Ok(Err(error)) => {
            tracing::error!("listing accounts failed: {error}");
            Vec::new()
        }
        Err(error) => {
            tracing::error!("the account listing task failed: {error}");
            Vec::new()
        }
    }
}

/// The J4 paste variant (FR-AC-02): parse the pasted Cookie request
/// header, validate it against the platform, and land the session
/// (encrypted, active) — or refuse with the specific reason and leave
/// the store untouched. The outcome carries the new card and the
/// ignored-lines note; the pasted text never echoes back.
#[tauri::command]
pub async fn paste_cookie<R: Runtime>(
    app: tauri::AppHandle<R>,
    text: String,
) -> Result<PasteLoginResult, AccountCommandError> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    let Some(service) = service else {
        return Err(AccountCommandError::unavailable());
    };
    let outcome = crate::account::paste::paste_login(
        Arc::clone(&service.store),
        Arc::clone(&service.cipher),
        Arc::clone(&service.probe),
        &text,
    )
    .await?;
    Ok(PasteLoginResult {
        account: outcome.account,
        skipped_lines: outcome.skipped_lines,
    })
}

/// The paste command's outcome DTO: the landed account plus the
/// ignored-lines note (the dialog's "已忽略 N 行" copy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PasteLoginResult {
    /// The landed account (the page's new card; no session material).
    pub account: AccountRecord,
    /// How many pasted lines could not be used.
    pub skipped_lines: usize,
}

/// The J4 cookies.txt variant (FR-AC-03): parse the browser-exported
/// Netscape cookies.txt text, keep the platform domain's cookies,
/// validate them against the platform, and land the session (encrypted,
/// active) — or refuse with the specific reason and leave the store
/// untouched. The outcome carries the new card and the parse's notes
/// (counts and bad line numbers); the file's text never echoes back.
#[tauri::command]
pub async fn import_cookies_txt<R: Runtime>(
    app: tauri::AppHandle<R>,
    text: String,
) -> Result<CookiesTxtOutcome, AccountCommandError> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    let Some(service) = service else {
        return Err(AccountCommandError::unavailable());
    };
    crate::account::cookies_txt::import_cookies_txt(
        Arc::clone(&service.store),
        Arc::clone(&service.cipher),
        Arc::clone(&service.probe),
        &text,
    )
    .await
    .map_err(AccountCommandError::from)
}

impl From<CookiesTxtError> for AccountCommandError {
    fn from(error: CookiesTxtError) -> Self {
        // FR-AC-03's distinct refusals — the page renders a copy per
        // code; a format refusal additionally names its first bad line
        // numbers. Field names, line numbers, and counts only — never a
        // cookie value (INV-ACC-01).
        match error {
            CookiesTxtError::Parse(CookiesTxtParseError::Empty) => Self {
                code: "account_cookies_txt_empty",
                message: "the cookies.txt file is empty".to_owned(),
                lines: None,
            },
            CookiesTxtError::Parse(CookiesTxtParseError::NotNetscape {
                first_bad,
                bad_lines,
            }) => Self {
                code: "account_cookies_txt_not_netscape",
                message: format!("no cookie line parsed; {bad_lines} line(s) were malformed"),
                lines: Some(first_bad),
            },
            CookiesTxtError::Parse(CookiesTxtParseError::NoPlatformCookies {
                other_domain,
                expired,
            }) => Self {
                code: "account_cookies_txt_no_platform",
                message: format!(
                    "no valid cookie for the platform domain ({other_domain} other-domain, {expired} expired)"
                ),
                lines: None,
            },
            CookiesTxtError::Parse(CookiesTxtParseError::MissingLoginKeys { missing }) => Self {
                code: "account_cookies_txt_missing_keys",
                message: format!("missing key cookie fields: {missing:?}"),
                lines: None,
            },
            CookiesTxtError::InvalidSession => Self {
                code: "account_cookies_txt_invalid",
                message: "the imported cookies failed validation".to_owned(),
                lines: None,
            },
            CookiesTxtError::Unverifiable(source) => Self {
                code: "account_cookies_txt_unverifiable",
                message: source.to_string(),
                lines: None,
            },
            CookiesTxtError::Landing(source) => Self {
                code: "account_cookies_txt_failed",
                message: source.to_string(),
                lines: None,
            },
            CookiesTxtError::Task(message) => Self {
                code: "account_cookies_txt_failed",
                message,
                lines: None,
            },
        }
    }
}

/// Renames one account's label (H1's inline edit): the use case trims
/// and validates (non-empty, ≤64 characters) before the row write;
/// the returned record is the page's updated card.
#[tauri::command]
pub async fn rename_account_label<R: Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
    label: String,
) -> Result<AccountRecord, AccountCommandError> {
    run_manage(app, move |service| {
        service.rename_label(&account_id, &label)
    })
    .await
}

/// The delete-confirmation dialog's data (IA-05 / FR-AC-04-A2): the
/// account being removed plus every task the deletion would unbind
/// (empty while the task table has no binding column — T 3.4's swap
/// point).
#[tauri::command]
pub async fn preview_delete_account<R: Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
) -> Result<DeletePreview, AccountCommandError> {
    run_manage(app, move |service| service.preview_delete(&account_id)).await
}

/// Deletes one account (A2): unbinds the affected tasks first, then
/// removes the row (the sealed cookie set leaves with it). A failure
/// at either step aborts with the row intact — the retry is safe.
#[tauri::command]
pub async fn delete_account<R: Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
) -> Result<DeleteOutcome, AccountCommandError> {
    run_manage(app, move |service| service.delete(&account_id)).await
}

/// Re-logs into one **expired** account (FR-AC-06-A2 重新登录): opens
/// the same J4 login window in recovery mode — a landed login replaces
/// the row's sealed cookie set and applies the `expired → active`
/// recovery edge, instead of inserting a new row. The outcome arrives
/// as `account_state_changed` events (`active` on the same
/// account id, `aborted` when the user gives up — the row then stays
/// expired, exactly as it was).
///
/// The wrong-state guard answers before any window opens: an unknown
/// id (`account_not_found`) or a row that is not expired
/// (`account_relogin_invalid` — the 添加 lane is the new-row flow; a
/// row that races to another state mid-flow is re-guarded by the
/// landing's transition CAS) refuses without side effects.
#[tauri::command]
pub async fn relogin_account<R: Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
) -> Result<(), AccountCommandError> {
    let service = service(&app)?;
    // The guard: the row must exist and be expired (a read on the
    // blocking pool, the storage convention).
    let service_for_guard = Arc::clone(&service);
    let guard_account_id = account_id.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || {
        service_for_guard
            .store
            .get(&guard_account_id)
            .map(|row| row.map(|row| row.status))
    })
    .await
    .map_err(|error| AccountCommandError {
        code: "account_task_failed",
        message: error.to_string(),
        lines: None,
    })?;
    let status = match joined {
        Ok(status) => status,
        Err(error) => {
            return Err(AccountCommandError {
                code: "account_task_failed",
                message: error.to_string(),
                lines: None,
            });
        }
    };
    match status {
        Some(crate::account::SessionStatus::Expired) => {}
        Some(other) => {
            tracing::warn!(
                account_id,
                status = other.code(),
                "the re-login entry refuses a row that is not expired"
            );
            return Err(AccountCommandError {
                code: "account_relogin_invalid",
                message: format!("the account is {other}, not expired"),
                lines: None,
            });
        }
        None => {
            return Err(AccountCommandError {
                code: "account_not_found",
                message: format!("no account with id {account_id}"),
                lines: None,
            });
        }
    }
    crate::account::login::start_relogin_window(
        &app,
        Arc::clone(&service.store),
        Arc::clone(&service.cipher),
        account_id,
    )
    .map_err(AccountCommandError::from)
}
