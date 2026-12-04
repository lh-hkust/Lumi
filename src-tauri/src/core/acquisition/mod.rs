//! The acquisition context (采集引擎, context map): job orchestration from
//! a pasted link to a registered library entry.
//!
//! T 1.8 lands the single-work pipeline — M1's whole journey (J1):
//!
//! * [`options`] — the [`DownloadOptions`] value object (配置快照,
//!   UL #10) and the global-defaults source it is sampled from;
//! * [`error`] — the pipeline's error surface: one stable, user-facing
//!   code per failure, one-to-one with the `errors.*` i18n keys;
//! * [`state`] — the in-memory run table, the progress event channel
//!   (FB-01), and the [`WorkEngine`] entry the IPC layer forwards to;
//! * [`pipeline`] — the orchestration itself: 解析 → 采集 → 付费/DRM
//!   检测（适配器层已拒绝，这里只消费标准错误）→ 下载 → 登记;
//! * [`preview`] — T 1.9's preview entry: 解析 + 采集 only, no
//!   downloads — the smart bar's preview card.
//!
//! T 2.1 grows the batch orchestration's first half ([`task`]): the
//! Task/Run/Item model (state machines + persistence + the spawn/retry/
//! cancel engine surface). The single-work execution now runs through
//! the same pipeline — every J1 paste is one manual task, one run, one
//! item — with TSK-02's task-level mutex enforced at spawn. The batch
//! listing kinds (翻页), the concurrency gate, and the incremental
//! cursor's behavior are the following tasks' scope (T 2.2–T 2.5).

pub mod error;
pub mod options;
pub mod pipeline;
pub mod preview;
pub mod state;
pub mod task;

pub use error::{DiskError, PipelineError, ALL_CODES};
pub use options::{
    ContentSwitches, DownloadOptions, OptionsSource, QualityChoice, SettingsOptionsSource,
};
pub use preview::PreviewCard;
pub use state::{
    ParsedTargetDto, RunId, WorkEngine, WorkOutcome, WorkRun, WorkRunSnapshot, WorkStatus,
};
pub use task::{
    ItemId, ItemRecord, ItemState, RunRecord, RunState, RunStats, SpawnOutcome, TaskId,
    TaskModelError, TaskModelStore, TaskRecord, TaskState, TriggerKind,
};
