//! The task model (T 2.1, FR-SC-01): Task / Run / Item — the acquisition
//! context's Phase 2 growth over the Phase 1 single-work pipeline.
//!
//! * [`model`] — the pure state machines (§3's transition tables), the
//!   terminal judgment (§3.2's 汇总判定), the T 3.6 trigger kinds with
//!   TSK-01's validation floor, and the error surface;
//! * [`store`] — the §7 table mapping (`task` / `run` / `run_item` /
//!   `incremental_cursor`) over SQLite, with gated transitions;
//! * [`bindings`] — the T 3.4 account-binding source: the real
//!   `AccountBindings` over the task table's `account_id` column (the
//!   T 3.1 deletion flow's swap-in);
//! * [`engine`] — the engine surface: `spawn_run` (TSK-02's mutex →
//!   `Coalesced`), `retry_item` (重试不新建 Run), `cancel_run`, the
//!   migrated J1 entry (`start_single_work`), scheduled-task creation
//!   (T 3.6), the T 3.4 account-listing creation with its session
//!   gate (`start_account_list_task`), and the TSK-17 startup sweep
//!   entry (`recover_interrupted_state`);
//! * [`recovery`] — the T 2.4 crash sweep itself: non-terminal runs →
//!   `failed{interrupted}` through the legal edges, orphaned `.part`
//!   half-products removed.
//!
//! Terms follow the ubiquitous language: Task is the 意图 (intent), Run
//! is one execution (历史/统计的主体), Item is one work's execution unit
//! (重试的最小单位). The state machines are the only authority — the UI
//! reads states, it never judges them.

pub mod bindings;
pub mod engine;
pub mod model;
pub mod recovery;
pub mod store;

pub use bindings::TaskAccountBindings;
pub(crate) use engine::RunLedger;
pub use engine::{FollowingAuthorSelection, FollowingPage, ListTaskStart, SpawnOutcome};
pub use model::{
    judge_terminal, validate_interval, InvalidInterval, ItemId, ItemState, ResolvedTarget, RunId,
    RunState, TaskId, TaskModelError, TaskState, TriggerKind, DEFAULT_IDLE_MIN_GAP_SECS,
    MAX_ITEM_RETRIES, MIN_INTERVAL_SECS,
};
pub use recovery::{SweepReport, INTERRUPTED_CODE};
pub use store::{ItemRecord, RunRecord, RunStats, RunTaskFacts, TaskModelStore, TaskRecord};
