//! The task table's account-binding source (T 3.4 / FR-AC-07): the real
//! implementation of the account context's [`AccountBindings`] port —
//! the swap-in T 3.1's deletion flow documented as its "T 3.4 swap
//! point" (see `account::manage`'s module docs).
//!
//! The port's shape stays exactly as T 3.1 delivered it:
//!
//! * [`AccountBindings::bound_tasks`] — the deletion dialog's
//!   受影响任务 list, read from the `task` table's `account_id` column
//!   (migration 008) — the T 3.1 dialog gains its real task list with
//!   no flow rework;
//! * [`AccountBindings::unbind`] — the pre-delete unbind
//!   (FR-AC-04-A2: 删除账号时提示受影响任务并解绑), zeroing the column
//!   so the tasks survive the account's removal unbound.
//!
//! The adapter lives here (not in the account context) because the
//! *task store* is the data owner: the account context stays decoupled
//! from task persistence — it declared the port, this module
//! implements it against the column that stores the facts. The
//! wiring (`app::init_account_state`) constructs it and swaps it into
//! the [`AccountService`](crate::account::AccountService)'s `bindings`
//! field, replacing T 3.1's [`NoAccountBindings`] stand-in.
//!
//! No session material passes through: ids and display names only.

use std::sync::Arc;

use crate::account::{AccountBindingError, AccountBindings, BoundTaskRef};

use super::store::TaskModelStore;

/// The production binding source over the task table's `account_id`
/// column (migration 008). One instance per wiring; every call goes
/// through the store's connection (the blocking-pool convention the
/// callers already honor — this type is the store's synchronous face,
/// the same discipline `TaskModelStore`'s own methods follow).
pub struct TaskAccountBindings {
    /// The task-model store owning the `task` table.
    tasks: Arc<TaskModelStore>,
}

impl TaskAccountBindings {
    /// Builds the binding source over the task store.
    pub fn new(tasks: Arc<TaskModelStore>) -> Self {
        Self { tasks }
    }
}

/// Maps a store failure onto the port's readable error surface (the
/// account context does not model the task store's taxonomy).
fn binding_error(error: super::TaskModelError) -> AccountBindingError {
    AccountBindingError(error.to_string())
}

impl AccountBindings for TaskAccountBindings {
    fn bound_tasks(&self, account_id: &str) -> Result<Vec<BoundTaskRef>, AccountBindingError> {
        let rows = self
            .tasks
            .bound_tasks_of_account(account_id)
            .map_err(binding_error)?;
        // `TaskId` is the row id both contexts agree on (an `i64`).
        Ok(rows
            .into_iter()
            .map(|(task_id, display_name)| BoundTaskRef {
                task_id,
                display_name,
            })
            .collect())
    }

    fn unbind(&self, account_id: &str) -> Result<usize, AccountBindingError> {
        self.tasks
            .unbind_tasks_of_account(account_id)
            .map_err(binding_error)
    }
}
