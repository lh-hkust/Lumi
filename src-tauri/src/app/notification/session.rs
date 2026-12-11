//! The sign-in-expired notification (T 4.2 / FR-SH-12-A2, FB-06).
//!
//! When an account's sign-in expires, the account context emits a
//! `session_expired` event. The Shell's forwarder hands each one here as a
//! [`SessionExpired`] — the notification module's own structure, so the
//! module never touches the account context — and this module sends one
//! system notification through the common gates ([`super::dispatch::notify`]).
//!
//! FB-06: each expiry of each account is told at most once. The
//! once-only guarantee belongs to the event's source (the state machine
//! emits only on the successful active → expired transition); this module
//! only guarantees that one event leads to at most one notification, and
//! records which expiries actually reached the user
//! ([`ExpiryNotices`]). That record drives the conditional merge with the
//! run-failure notification: a run that failed because the bound account's
//! sign-in expired and archived nothing is not told again *only* when the
//! record says the expiry was already told.
//!
//! The record is keyed by account and starts over at every new
//! `session_expired` event for that account — a re-login followed by
//! another expiry is a new expiry and is told again. It is not cleaned
//! when an account is deleted: a deleted account's tasks are unbound, so
//! no later run looks the account up again.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Manager, Runtime};

use crate::core::acquisition::state::RunFinished;
use crate::core::acquisition::task::{TaskId, TaskModelStore};

use super::dispatch;
use super::policy::LOGIN_EXPIRED_CODE;
use super::questions::{NeedNow, NeedToKnow, NextStep, NotificationBuilder, NotificationRequest};
use super::route::JumpTarget;
use super::texts;

/// A sign-in expiry, as the Shell hands it to the notification module.
///
/// The payload is the identity only — never session material (INV-ACC-01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionExpired {
    /// The account whose session fell.
    pub(crate) account_id: String,
    /// The platform the session belongs to.
    pub(crate) platform: String,
}

/// The accounts whose current sign-in expiry has already reached the user
/// through a system notification — FB-06's merge record.
///
/// Interior mutability over a `std` mutex: every access is short and never
/// awaits while held. Managed as Tauri state by the module's `init`.
#[derive(Debug, Default)]
pub(crate) struct ExpiryNotices {
    notified: Mutex<HashSet<String>>,
}

impl ExpiryNotices {
    /// A new expiry of `account` starts unrecorded: whatever was told
    /// before belongs to an earlier expiry.
    fn restart(&self, account: &str) {
        self.notified
            .lock()
            .expect("expiry record lock")
            .remove(account);
    }

    /// The expiry of `account` reached the user.
    fn record(&self, account: &str) {
        self.notified
            .lock()
            .expect("expiry record lock")
            .insert(account.to_owned());
    }

    /// Whether the expiry of `account` reached the user.
    fn was_notified(&self, account: &str) -> bool {
        self.notified
            .lock()
            .expect("expiry record lock")
            .contains(account)
    }
}

/// The sign-in-expired notification, with its three answers (FB-06):
/// the user needs to know — the tasks that use this account will fail;
/// now — a failed task does not retry by itself, so the sooner they sign
/// in again, the fewer works are missed; and what to do — go to the
/// accounts page and sign in again.
fn request_for(language: Option<&str>) -> Result<NotificationRequest, String> {
    Ok(
        NotificationBuilder::about(texts::session_expired(language)?)
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::Yes)
            .next_step(NextStep::Ask(JumpTarget::Accounts))
            .build(),
    )
}

/// The `session_expired` consumer (FR-SH-12-A2): sends one "登录已失效"
/// notification through the common gates, and records the expiry as told
/// when it was actually sent.
///
/// A notification held back by any gate (the user is watching the app,
/// 免打扰, the switch is off) is not queued or re-sent, and leaves the
/// expiry unrecorded — so a run that then fails on this sign-in is told
/// as usual (FR-SH-12-A8).
pub(crate) async fn handle_session_expired<R: Runtime>(
    app: &AppHandle<R>,
    expiry: &SessionExpired,
) {
    restart_record(app, &expiry.account_id);
    let language = dispatch::ui_language(app).await;
    let request = match request_for(language.as_deref()) {
        Ok(request) => request,
        Err(error) => {
            tracing::warn!(
                error,
                "the sign-in-expired notification could not be worded; nothing is shown"
            );
            return;
        }
    };
    let sent = dispatch::notify(app, request).await;
    if sent {
        record_sent(app, &expiry.account_id);
    }
    tracing::debug!(
        account_id = %expiry.account_id,
        platform = %expiry.platform,
        sent,
        "a sign-in expiry reached the notification module"
    );
}

/// Whether the sign-in-expired notification for the run's bound account
/// and its current expiry was actually sent (FB-06's merge condition).
///
/// Only the runs the merge could silence cost a lookup: a failure whose
/// reason is the expired sign-in and which archived nothing new. For those,
/// the run's task is read from the task table on the blocking pool; a task
/// with no bound account, an unreadable row or a missing record all answer
/// `false` — the failure is then told as usual.
pub(crate) async fn expiry_notified_for<R: Runtime>(
    app: &AppHandle<R>,
    event: &RunFinished,
) -> bool {
    if event.stats.succeeded != 0
        || event.failure_code.as_deref() != Some(LOGIN_EXPIRED_CODE)
        || !matches!(
            event.state,
            crate::core::acquisition::task::RunState::Partial
                | crate::core::acquisition::task::RunState::Failed
        )
    {
        return false;
    }
    let Some(account) = account_of_task(app, event.task_id).await else {
        return false;
    };
    app.try_state::<ExpiryNotices>()
        .is_some_and(|notices| notices.was_notified(&account))
}

/// The account a task is bound to, read from the task table on the
/// blocking pool; `None` when the task has no binding or its row cannot be
/// read.
pub(crate) async fn account_of_task<R: Runtime>(
    app: &AppHandle<R>,
    task_id: TaskId,
) -> Option<String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<Arc<TaskModelStore>>()?
            .task(task_id)
            .ok()?
            .account_id
    })
    .await
    .ok()
    .flatten()
}

/// Starts the record of `account`'s current expiry over.
fn restart_record<R: Runtime>(app: &AppHandle<R>, account: &str) {
    if let Some(notices) = app.try_state::<ExpiryNotices>() {
        notices.restart(account);
    }
}

/// Records that `account`'s current expiry reached the user.
fn record_sent<R: Runtime>(app: &AppHandle<R>, account: &str) {
    if let Some(notices) = app.try_state::<ExpiryNotices>() {
        notices.record(account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::notification::test_support::{finished_for, Harness};
    use crate::core::acquisition::task::RunState;

    /// One sign-in expiry of `account`.
    fn expiry(account: &str) -> SessionExpired {
        SessionExpired {
            account_id: account.to_owned(),
            platform: "douyin".to_owned(),
        }
    }

    /// Hands one expiry of `account` to the module.
    fn expire(harness: &Harness, account: &str) {
        tauri::async_runtime::block_on(handle_session_expired(
            harness.app.handle(),
            &expiry(account),
        ));
    }

    /// Lets the run of `task` reach a terminal and reports it.
    fn finish(harness: &Harness, task: TaskId, state: RunState, code: &str, created: i64) {
        tauri::async_runtime::block_on(dispatch::handle_run_finished(
            harness.app.handle(),
            finished_for(task, state, Some(code), created, 0),
        ));
    }

    /// Whether the module recorded the expiry of `account` as told.
    fn told(harness: &Harness, account: &str) -> bool {
        harness.app.state::<ExpiryNotices>().was_notified(account)
    }

    /// FR-SH-12-A2: in the background, with the switch on and outside
    /// 免打扰, one event sends one "登录已失效" notification whose
    /// destination is the accounts page.
    #[test]
    fn a_sign_in_expiry_is_told_once_towards_the_accounts_page() {
        let harness = Harness::new(None, false);
        expire(&harness, "account-1");

        let shown = harness.shown();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].text().title, "登录已失效");
        assert!(
            shown[0].text().body.contains("重新登录"),
            "{}",
            shown[0].text().body
        );
        assert_eq!(
            shown[0].questions().next_step,
            NextStep::Ask(JumpTarget::Accounts)
        );
        assert!(told(&harness, "account-1"));
    }

    /// Each account is told by its own notification; accounts are never
    /// merged into one.
    #[test]
    fn every_account_is_told_separately() {
        let harness = Harness::new(None, false);
        expire(&harness, "account-1");
        expire(&harness, "account-2");

        assert_eq!(harness.shown().len(), 2);
        assert!(told(&harness, "account-1"));
        assert!(told(&harness, "account-2"));
    }

    /// FR-SH-12-A4: the switch off, or 免打扰, holds the sign-in-expired
    /// notification back — and the expiry stays unrecorded.
    #[test]
    fn the_switch_and_quiet_hold_the_sign_in_expiry_back() {
        let off = Harness::new(Some(false), false);
        expire(&off, "account-1");
        assert!(off.shown().is_empty(), "the switch is off");
        assert!(!told(&off, "account-1"));

        let quiet = Harness::new(None, true);
        expire(&quiet, "account-1");
        assert!(quiet.shown().is_empty(), "免打扰");
        assert!(!told(&quiet, "account-1"));
    }

    /// FR-SH-12-A5 (FB-06): once the expiry was told, the run that then
    /// fails on it with nothing new is not told again.
    #[test]
    fn a_told_expiry_merges_the_later_run_failure() {
        let harness = Harness::new(None, false);
        let task = harness.task_bound_to(Some("account-1"));
        expire(&harness, "account-1");
        assert_eq!(harness.shown().len(), 1);

        finish(&harness, task, RunState::Failed, "login_expired", 0);
        assert_eq!(harness.shown().len(), 1, "the failure is not repeated");

        // ...and that holds for the next scheduled run too (hours later).
        finish(&harness, task, RunState::Partial, "login_expired", 0);
        assert_eq!(harness.shown().len(), 1);
    }

    /// FR-SH-12-A8: the run failure is told as usual when the expiry was
    /// not told — here because the task is bound to no account.
    #[test]
    fn an_unbound_task_failure_is_told_even_though_some_account_expired() {
        let harness = Harness::new(None, false);
        let task = harness.task_bound_to(None);
        expire(&harness, "account-1");
        assert_eq!(harness.shown().len(), 1);

        finish(&harness, task, RunState::Failed, "login_expired", 0);
        let shown = harness.shown();
        assert_eq!(shown.len(), 2, "the failure is told too");
        assert_eq!(shown[1].text().title, "收藏失败");
    }

    /// FR-SH-12-A8: the expiry notification was held back (here by 免打扰),
    /// so the run failure that follows is told — the user has heard
    /// nothing about this expiry yet.
    #[test]
    fn a_held_back_expiry_leaves_the_run_failure_to_be_told() {
        let harness = Harness::new(None, true);
        let task = harness.task_bound_to(Some("account-1"));
        expire(&harness, "account-1");
        assert!(harness.shown().is_empty(), "the expiry was held back");

        harness.set_quiet(false);
        finish(&harness, task, RunState::Failed, "login_expired", 0);
        assert_eq!(harness.shown().len(), 1, "the failure is told");
    }

    /// FR-SH-12-A8: the bound account is gone, so there is no record of a
    /// told expiry — the run failure is told.
    #[test]
    fn a_failure_for_a_deleted_account_is_told() {
        let harness = Harness::new(None, false);
        let task = harness.task_bound_to(Some("account-gone"));

        finish(&harness, task, RunState::Failed, "login_expired", 0);
        assert_eq!(harness.shown().len(), 1);
    }

    /// FR-SH-12-A7: a run that failed on the expired sign-in but archived
    /// new works is told as "收藏部分完成", towards the task center — told
    /// expiry or not.
    #[test]
    fn a_partial_run_with_new_works_is_told_even_when_the_expiry_was() {
        let harness = Harness::new(None, false);
        let task = harness.task_bound_to(Some("account-1"));
        expire(&harness, "account-1");

        finish(&harness, task, RunState::Partial, "login_expired", 6);
        let shown = harness.shown();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].text().title, "收藏部分完成");
        assert_eq!(
            shown[1].questions().next_step,
            NextStep::Ask(JumpTarget::TaskCenter)
        );
    }

    /// The record starts over at every new event: after a re-login, a
    /// second expiry is a new expiry. When its notification is held back,
    /// the earlier "told" no longer merges the next failure.
    #[test]
    fn a_new_expiry_starts_the_record_over() {
        let harness = Harness::new(None, false);
        let task = harness.task_bound_to(Some("account-1"));
        expire(&harness, "account-1");
        assert!(told(&harness, "account-1"));

        harness.set_quiet(true);
        expire(&harness, "account-1");
        assert!(
            !told(&harness, "account-1"),
            "the second expiry was not told"
        );

        harness.set_quiet(false);
        finish(&harness, task, RunState::Failed, "login_expired", 0);
        assert_eq!(harness.shown().len(), 2, "the failure is told");
    }

    /// The account binding comes from the task table; a task with no
    /// binding or an unknown task answers `None`.
    #[test]
    fn the_account_of_a_task_comes_from_the_task_table() {
        let harness = Harness::new(None, false);
        let bound = harness.task_bound_to(Some("account-1"));
        let free = harness.task_bound_to(None);
        assert_eq!(
            tauri::async_runtime::block_on(account_of_task(harness.app.handle(), bound)),
            Some("account-1".to_owned())
        );
        assert_eq!(
            tauri::async_runtime::block_on(account_of_task(harness.app.handle(), free)),
            None
        );
        assert_eq!(
            tauri::async_runtime::block_on(account_of_task(harness.app.handle(), 9_999)),
            None
        );
    }

    /// Without the managed record and channel (a bare app), handling an
    /// expiry is a quiet no-op.
    #[test]
    fn a_bare_app_handles_an_expiry_without_failing() {
        let app = tauri::test::mock_app();
        tauri::async_runtime::block_on(handle_session_expired(app.handle(), &expiry("a")));
    }

    /// The layering rule behind the `SessionExpired` conversion: the
    /// notification module never names the account context. Pinned on the
    /// module's own sources, their test modules excluded.
    #[test]
    fn the_notification_module_names_no_account_type() {
        let sources = [
            include_str!("session.rs"),
            include_str!("dispatch.rs"),
            include_str!("policy.rs"),
            include_str!("texts.rs"),
            include_str!("mod.rs"),
        ];
        for source in sources {
            let shipped = source.split("#[cfg(test)]").next().unwrap_or_default();
            assert!(
                !shipped.contains("crate::account"),
                "a notification module file names the account context"
            );
        }
    }

    /// FR-SH-12-A2 and A6 through the real chain, offline: the account
    /// context's own event → the app's forwarder → one notification. An
    /// account that is already expired emits no event when inspected
    /// again, so no second notification follows.
    #[tokio::test]
    async fn a_real_sign_in_expiry_is_told_once_through_the_forwarder() {
        use std::time::Duration;

        use async_trait::async_trait;

        use crate::account::cookies::KeyCookies;
        use crate::account::crypto::{AccountCipher, StaticKeyProvider};
        use crate::account::login::complete_login;
        use crate::account::maintenance::InspectionOutcome;
        use crate::account::probe::{ProbeError, ProbeOutcome, SessionProbe};
        use crate::account::store::AccountStore;
        use crate::account::{AccountService, NoAccountBindings};

        /// A probe that always answers "login required".
        struct LoginRequired;

        #[async_trait]
        impl SessionProbe for LoginRequired {
            async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
                Ok(ProbeOutcome::LoginRequired)
            }
        }

        let harness = Harness::new(None, false);
        let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let service = Arc::new(AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(NoAccountBindings),
            Arc::new(LoginRequired),
        ));
        // Synthetic placeholder values — never a real credential.
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "t42-it-session".to_owned()),
            ("ttwid".to_owned(), "t42-it-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
        crate::app::spawn_session_expired_forwarder(
            harness.app.handle().clone(),
            Arc::clone(&service),
        );

        let outcome = service
            .inspect_session(&account_id)
            .await
            .expect("the inspection runs");
        assert_eq!(outcome, InspectionOutcome::Invalidated);
        // The forwarder runs on tauri's runtime: wait for it, scheduling-paced.
        for _ in 0..200 {
            if !harness.shown().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let shown = harness.shown();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].text().title, "登录已失效");
        assert!(told(&harness, &account_id));

        // A6: already expired — the re-inspection emits no event.
        let again = service
            .inspect_session(&account_id)
            .await
            .expect("the re-inspection runs");
        assert_eq!(again, InspectionOutcome::Inactive);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(harness.shown().len(), 1, "no second notification");
    }
}
