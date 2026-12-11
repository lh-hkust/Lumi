//! Shared stand-ins for the notification module's tests: a recorder for
//! the platform channel, a quiet source with a fixed answer, and a mock
//! app carrying every piece of state the module reads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::test::MockRuntime;
use tauri::{App, Manager};

use crate::core::acquisition::state::RunFinished;
use crate::core::acquisition::task::{RunState, RunStats, TaskId, TaskModelStore};
use crate::core::acquisition::DownloadOptions;
use crate::storage::database::Database;
use crate::storage::settings::SettingsStore;

use super::dispatch::{NotificationSink, ENABLED_KEY};
use super::questions::NotificationRequest;
use super::quiet::QuietSource;
use super::session::ExpiryNotices;

/// A recorder standing in for the platform channel.
#[derive(Default)]
pub(crate) struct RecordingSink {
    /// The notifications the recorder was handed, oldest first.
    pub(crate) shown: Mutex<Vec<NotificationRequest>>,
}

impl NotificationSink for RecordingSink {
    fn show(&self, notification: &NotificationRequest) -> Result<(), String> {
        self.shown
            .lock()
            .expect("recorder lock")
            .push(notification.clone());
        Ok(())
    }
}

/// A quiet source whose answer the test can flip between steps.
#[derive(Default)]
pub(crate) struct ToggleQuiet(pub(crate) Arc<AtomicBool>);

impl QuietSource for ToggleQuiet {
    fn is_quiet(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A mock app with everything the notification module reads: an
/// in-memory settings store, a recorder for the channel, a quiet source,
/// the sign-in-expiry record and a task table — plus the handles the
/// assertions need.
pub(crate) struct Harness {
    /// The mock app.
    pub(crate) app: App<MockRuntime>,
    /// The recorder installed as the notification channel.
    pub(crate) sink: Arc<RecordingSink>,
    /// The task table the app was given.
    pub(crate) tasks: Arc<TaskModelStore>,
    /// The quiet source's switch.
    quiet: Arc<AtomicBool>,
}

impl Harness {
    /// Builds the harness. `switch` is the stored `notifications.enabled`
    /// row (`None` leaves it unset); `quiet` is the quiet source's answer.
    pub(crate) fn new(switch: Option<bool>, quiet: bool) -> Self {
        let app = tauri::test::mock_app();
        let store = SettingsStore::open_in_memory().expect("in-memory store");
        if let Some(enabled) = switch {
            store
                .set_bool(ENABLED_KEY, enabled)
                .expect("the switch writes");
        }
        app.manage(store);
        let sink = Arc::new(RecordingSink::default());
        app.manage(Arc::clone(&sink) as Arc<dyn NotificationSink>);
        let quiet_switch = Arc::new(AtomicBool::new(quiet));
        app.manage(Arc::new(ToggleQuiet(Arc::clone(&quiet_switch))) as Arc<dyn QuietSource>);
        app.manage(ExpiryNotices::default());
        let tasks = Arc::new(TaskModelStore::new(
            Database::open_in_memory().expect("in-memory task db"),
        ));
        app.manage(Arc::clone(&tasks));
        Self {
            app,
            sink,
            tasks,
            quiet: quiet_switch,
        }
    }

    /// Flips the quiet source's answer for the steps that follow.
    pub(crate) fn set_quiet(&self, quiet: bool) {
        self.quiet.store(quiet, Ordering::SeqCst);
    }

    /// The notifications the recorder was handed, oldest first.
    pub(crate) fn shown(&self) -> Vec<NotificationRequest> {
        shown(&self.sink)
    }

    /// A manual task, bound to `account` when one is given; its id.
    pub(crate) fn task_bound_to(&self, account: Option<&str>) -> TaskId {
        let task = self
            .tasks
            .insert_manual_task("tpipe://work/w-1", &DownloadOptions::default(), None)
            .expect("the task persists");
        if let Some(account) = account {
            self.tasks
                .bind_task_account(task, account)
                .expect("the binding writes");
        }
        task
    }
}

/// A mock app and its recorder — the two handles the dispatcher tests use.
pub(crate) fn app_with(
    switch: Option<bool>,
    quiet: bool,
) -> (App<MockRuntime>, Arc<RecordingSink>) {
    let harness = Harness::new(switch, quiet);
    (harness.app, harness.sink)
}

/// The notifications the recorder was handed, oldest first.
pub(crate) fn shown(sink: &RecordingSink) -> Vec<NotificationRequest> {
    sink.shown.lock().expect("recorder lock").clone()
}

/// A finished run of task 1 with the given terminal facts.
pub(crate) fn finished(
    state: RunState,
    code: Option<&str>,
    succeeded: i64,
    skipped: i64,
) -> RunFinished {
    finished_for(1, state, code, succeeded, skipped)
}

/// A finished run of `task_id` with the given terminal facts.
pub(crate) fn finished_for(
    task_id: TaskId,
    state: RunState,
    code: Option<&str>,
    succeeded: i64,
    skipped: i64,
) -> RunFinished {
    RunFinished {
        run_id: 1,
        task_id,
        state,
        failure_code: code.map(str::to_owned),
        stats: RunStats {
            total_items: succeeded + skipped,
            succeeded,
            skipped,
            failed: 0,
            rejected: 0,
            retries: 0,
        },
    }
}
