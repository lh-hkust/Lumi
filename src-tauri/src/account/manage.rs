//! The account management use cases (T 3.1 / FR-AC-04): the label
//! rename (H1), and the deletion flow (IA-05's confirmation +
//! FR-AC-04-A2's “提示受影响任务并解绑”).
//!
//! # The deletion flow and the task-binding seam (A2's scope split)
//!
//! The M2 task table (`task`: source_url / options_json / trigger_kind
//! / state / display_name) carries **no account binding column** —
//! task→account binding is FR-AC-07's T 3.4, which adds the column.
//! T 3.1 therefore delivers A2 as the full flow behind an injectable
//! seam instead of a stub:
//!
//! * [`AccountBindings`] — the account context's port for “which
//!   persisted tasks reference this account” (`bound_tasks`) and
//!   “unbind them” (`unbind`);
//! * [`NoAccountBindings`] — the production default while the task
//!   table has no binding column: zero bound tasks, zero unbinds (the
//!   delete flow still runs; the dialog simply has no affected-task
//!   list to show);
//! * the preview/delete use cases and the IPC commands are complete
//!   and tested against a scripted mock binding source, so T 3.4's
//!   change is one swap: register the store-backed implementation and
//!   the dialog gains its task list with no flow rework.
//!
//! **Order of operations** (delete): unbind first, then remove the
//! row. A failure at either step aborts with the row intact —
//! user-recoverable by retrying the delete. Unbinding-then-deleting
//! never leaves tasks pointing at a deleted account (the reverse
//! order could).
//!
//! No session material passes through this module: previews and
//! outcomes carry identity, status, and audit facts only (the row's
//! ciphertext is destroyed with the row, never surfaced).

use serde::Serialize;

use crate::account::session::SessionStatus;
use crate::account::store::{AccountRecord, AccountStore, AccountStoreError};

/// The longest label the rename accepts (in characters — CJK labels
/// count characters, not bytes).
pub const LABEL_MAX_CHARS: usize = 64;

/// One task currently bound to an account — the delete dialog's
/// affected-task list entry. `task_id` is the task table's row id
/// (T 3.4's binding implementation owns the mapping; the account
/// context stays decoupled from the task store).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoundTaskRef {
    /// The bound task's row id.
    pub task_id: i64,
    /// The task's display name, when one was seeded at creation.
    pub display_name: Option<String>,
}

/// The delete-confirmation dialog's data (IA-05): the account being
/// removed plus every task the deletion would unbind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeletePreview {
    /// The account the delete targets.
    pub account: AccountRecord,
    /// The tasks bound to it (empty while no binding column exists —
    /// see the module docs).
    pub bound_tasks: Vec<BoundTaskRef>,
}

/// The completed deletion's facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeleteOutcome {
    /// The removed account's id.
    pub account_id: String,
    /// How many tasks were unbound on the way out.
    pub unbound_tasks: usize,
}

/// The task-binding port (see the module docs for the seam's scope
/// split). Implementations must be idempotent: `unbind` for an
/// already-unbound account is a zero, not an error.
pub trait AccountBindings: Send + Sync {
    /// The tasks currently bound to the account (the dialog's list).
    fn bound_tasks(&self, account_id: &str) -> Result<Vec<BoundTaskRef>, AccountBindingError>;

    /// Unbinds every task bound to the account; returns how many were
    /// unbound. Runs **before** the account row is removed (the
    /// module docs' order rationale).
    fn unbind(&self, account_id: &str) -> Result<usize, AccountBindingError>;
}

/// The binding failure (the seam's readable surface — the account
/// context does not model the task store's error taxonomy).
#[derive(Debug, thiserror::Error)]
#[error("the task binding source failed: {0}")]
pub struct AccountBindingError(pub String);

/// The production binding source **until T 3.4 lands the task table's
/// account binding column** (see the module docs): no task can be
/// bound, so previews show no affected tasks and deletes unbind
/// nothing. T 3.4 replaces this with the store-backed implementation
/// — the flows around it stay unchanged.
pub struct NoAccountBindings;

impl AccountBindings for NoAccountBindings {
    fn bound_tasks(&self, _account_id: &str) -> Result<Vec<BoundTaskRef>, AccountBindingError> {
        Ok(Vec::new())
    }

    fn unbind(&self, _account_id: &str) -> Result<usize, AccountBindingError> {
        Ok(0)
    }
}

/// The management use cases' failure surface.
#[derive(Debug, thiserror::Error)]
pub enum ManageError {
    /// The store write or read failed.
    #[error(transparent)]
    Store(#[from] AccountStoreError),
    /// The binding source failed (the deletion aborted before the
    /// row was touched).
    #[error(transparent)]
    Binding(#[from] AccountBindingError),
    /// No account carries the id.
    #[error("no account with id {account_id}")]
    NotFound { account_id: String },
    /// The proposed label breaks a label rule.
    #[error("the label is invalid: {reason}")]
    InvalidLabel { reason: LabelRule },
}

/// Which label rule the proposed label broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelRule {
    /// Empty or whitespace-only.
    Empty,
    /// Longer than [`LABEL_MAX_CHARS`] characters.
    TooLong,
}

impl std::fmt::Display for LabelRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LabelRule::Empty => f.write_str("empty after trimming"),
            LabelRule::TooLong => write!(f, "longer than {LABEL_MAX_CHARS} characters"),
        }
    }
}

/// Normalizes and validates a proposed label (H1's edit rules):
/// surrounding whitespace trims away, the result must be non-empty
/// and at most [`LABEL_MAX_CHARS`] characters. The trimmed spelling
/// is what the store persists.
pub fn validate_label(raw: &str) -> Result<String, LabelRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LabelRule::Empty);
    }
    if trimmed.chars().count() > LABEL_MAX_CHARS {
        return Err(LabelRule::TooLong);
    }
    Ok(trimmed.to_owned())
}

/// Renames one account's label (H1): validate → write → read back the
/// row. The returned record is the page's updated card.
pub fn rename_label(
    store: &AccountStore,
    account_id: &str,
    raw_label: &str,
) -> Result<AccountRecord, ManageError> {
    let label = validate_label(raw_label).map_err(|reason| ManageError::InvalidLabel { reason })?;
    let changed = store.rename_label(account_id, &label)?;
    if !changed {
        return Err(ManageError::NotFound {
            account_id: account_id.to_owned(),
        });
    }
    // The row just changed, so it exists; a None here is the raced
    // delete mapping onto the same not-found error.
    store.get(account_id)?.ok_or(ManageError::NotFound {
        account_id: account_id.to_owned(),
    })
}

/// The delete-confirmation's data (IA-05 / A2): the account plus the
/// tasks the deletion would unbind.
pub fn preview_delete(
    store: &AccountStore,
    bindings: &dyn AccountBindings,
    account_id: &str,
) -> Result<DeletePreview, ManageError> {
    let account = store.get(account_id)?.ok_or(ManageError::NotFound {
        account_id: account_id.to_owned(),
    })?;
    let bound_tasks = bindings.bound_tasks(account_id)?;
    Ok(DeletePreview {
        account,
        bound_tasks,
    })
}

/// Deletes one account (A2): unbind the affected tasks, then remove
/// the row. See the module docs for the order rationale — a failure
/// at either step aborts with the row intact.
pub fn delete_account(
    store: &AccountStore,
    bindings: &dyn AccountBindings,
    account_id: &str,
) -> Result<DeleteOutcome, ManageError> {
    let account = store.get(account_id)?.ok_or(ManageError::NotFound {
        account_id: account_id.to_owned(),
    })?;
    // Ids only — the deleted row's shape is safe to log (no session
    // material ever was on it).
    tracing::info!(
        account_id = %account.account_id,
        platform = %account.platform,
        status = %SessionStatus::code(account.status),
        "account deletion confirmed"
    );
    let unbound = bindings.unbind(account_id)?;
    let removed = store.delete(account_id)?;
    if !removed {
        // The row vanished between the read and the delete — the
        // caller's id no longer names an account.
        return Err(ManageError::NotFound {
            account_id: account_id.to_owned(),
        });
    }
    Ok(DeleteOutcome {
        account_id: account_id.to_owned(),
        unbound_tasks: unbound,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::crypto::{AccountCipher, StaticKeyProvider};
    use crate::account::store::NewAccount;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A scripted binding source: seeded task refs per account, an
    /// unbind counter, and an optional failure to inject.
    struct ScriptedBindings {
        tasks: Vec<BoundTaskRef>,
        unbound: AtomicUsize,
        fail_unbind: bool,
    }

    impl AccountBindings for ScriptedBindings {
        fn bound_tasks(&self, _account_id: &str) -> Result<Vec<BoundTaskRef>, AccountBindingError> {
            Ok(self.tasks.clone())
        }

        fn unbind(&self, _account_id: &str) -> Result<usize, AccountBindingError> {
            if self.fail_unbind {
                return Err(AccountBindingError("injected".to_owned()));
            }
            self.unbound.fetch_add(1, Ordering::SeqCst);
            Ok(self.tasks.len())
        }
    }

    /// One in-memory store holding a single `douyin` account.
    fn store_with_one_account() -> (crate::account::store::AccountStore, String) {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
        let account_id = "acc-1".to_owned();
        let sealed = cipher
            .seal(&account_id, "douyin", "sessionid=abc; ttwid=device")
            .expect("seal");
        store
            .insert_active(
                &NewAccount {
                    account_id: account_id.clone(),
                    platform: "douyin".to_owned(),
                    label: "douyin".to_owned(),
                    created_at: "2026-12-04T01:00:00Z".to_owned(),
                },
                &sealed,
            )
            .expect("insert");
        (store, account_id)
    }

    /// The label rules: trimming, the empty refusal, the length cap in
    /// characters (CJK labels count characters, not bytes).
    #[test]
    fn label_rules_trim_and_bound() {
        assert_eq!(validate_label("  个人号  ").expect("valid"), "个人号");
        assert_eq!(validate_label("personal").expect("valid"), "personal");
        assert_eq!(validate_label("   ").err(), Some(LabelRule::Empty));
        assert_eq!(validate_label("").err(), Some(LabelRule::Empty));
        // 64 CJK characters pass; the 65th fails.
        let sixty_four = "个".repeat(LABEL_MAX_CHARS);
        assert!(validate_label(&sixty_four).is_ok());
        assert_eq!(
            validate_label(&format!("{}个", sixty_four)).err(),
            Some(LabelRule::TooLong)
        );
        // An ASCII over-length label fails too.
        assert_eq!(
            validate_label(&"x".repeat(LABEL_MAX_CHARS + 1)).err(),
            Some(LabelRule::TooLong)
        );
    }

    /// H1's use case: the rename validates, writes, and reads back the
    /// row; invalid labels and unknown ids fail with distinct errors.
    #[test]
    fn rename_use_case_round_trips() {
        let (store, account_id) = store_with_one_account();
        let record = rename_label(&store, &account_id, "  工作号 ").expect("the rename lands");
        assert_eq!(record.label, "工作号");
        assert_eq!(record.platform, "douyin");

        let invalid = rename_label(&store, &account_id, "   ");
        assert!(matches!(invalid, Err(ManageError::InvalidLabel { .. })));
        let missing = rename_label(&store, "acc-x", "标签");
        assert!(matches!(missing, Err(ManageError::NotFound { .. })));
    }

    /// A2's use case: the preview reports the bound tasks; the delete
    /// unbinds them and removes the row; a second delete is not-found.
    #[test]
    fn delete_previews_unbinds_and_removes() {
        let (store, account_id) = store_with_one_account();
        let bindings = ScriptedBindings {
            tasks: vec![BoundTaskRef {
                task_id: 7,
                display_name: Some("每天备份这个作者".to_owned()),
            }],
            unbound: AtomicUsize::new(0),
            fail_unbind: false,
        };
        let preview = preview_delete(&store, &bindings, &account_id).expect("preview");
        assert_eq!(preview.bound_tasks.len(), 1);
        assert_eq!(preview.bound_tasks[0].task_id, 7);
        assert_eq!(preview.account.label, "douyin");

        let outcome = delete_account(&store, &bindings, &account_id).expect("delete");
        assert_eq!(outcome.unbound_tasks, 1);
        assert_eq!(
            bindings.unbound.load(Ordering::SeqCst),
            1,
            "the unbind ran once"
        );
        assert_eq!(store.count().expect("count"), 0);
        assert!(matches!(
            delete_account(&store, &bindings, &account_id),
            Err(ManageError::NotFound { .. })
        ));
    }

    /// The order rationale: an unbind failure aborts **before** the
    /// row is removed — the account survives, the retry is safe.
    #[test]
    fn unbind_failure_keeps_the_account() {
        let (store, account_id) = store_with_one_account();
        let bindings = ScriptedBindings {
            tasks: vec![],
            unbound: AtomicUsize::new(0),
            fail_unbind: true,
        };
        assert!(delete_account(&store, &bindings, &account_id).is_err());
        assert_eq!(store.count().expect("count"), 1, "the row is intact");
    }

    /// The production default while the task table has no binding
    /// column: previews carry no tasks, deletes unbind nothing and
    /// still remove the row (the T 3.4 swap point).
    #[test]
    fn no_bindings_default_is_empty_but_complete() {
        let (store, account_id) = store_with_one_account();
        let preview = preview_delete(&store, &NoAccountBindings, &account_id).expect("preview");
        assert_eq!(preview.bound_tasks, Vec::new());
        let outcome = delete_account(&store, &NoAccountBindings, &account_id).expect("delete");
        assert_eq!(outcome.unbound_tasks, 0);
        assert_eq!(store.count().expect("count"), 0);
    }
}
