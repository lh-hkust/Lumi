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
//! item — with TSK-02's task-level mutex enforced at spawn.
//!
//! T 2.2 lands the batch listing journey ([`listing`]): the three
//! ListMode calibers' paged collection (作品/点赞/收藏夹, plus the
//! 合集/音乐页 link variants), the batch run's execution path (翻页发现
//! → 建 Item → the same per-item pipeline → Run 终态汇总), the listing
//! filters (数量上限/时间范围), and the J2-E2 visibility probe.
//!
//! T 2.5 lands the incremental machinery inside that walk ([`listing`]'s
//! module docs, 任务模型 §5): the `author_posts` watermark (只拉更新 +
//! 双保险), the likes/collections early stop (连续 20 条早停), the
//! fetch-boundary dedup (判重前移, TSK-14 — the `redownload_missing`
//! fork rides the live setting in [`options`]), and the terminal-only
//! cursor persistence (TSK-15, wired through the ledger in [`task`]).
//!
//! T 2.3 lands the risk-control surfaces ([`throttle`]): the global
//! concurrency gate (TSK-05, runs wait for it before `queued → running`),
//! the TSK-11 backoff ladder, and the TSK-12 platform circuit breaker —
//! the engine's self-healing vocabulary, one home, no adapter ever
//! learns about backoff.
//!
//! T 4.2 adds the `run_finished` domain event ([`RunFinished`]): the
//! ledger and the cancel path announce the store's terminal record on the
//! engine's channel ([`WorkEngine::subscribe_run_finished`]) — the payload
//! the Shell's notification and tray-badge consumers decide on.

pub mod error;
pub mod listing;
pub mod options;
pub mod pipeline;
pub mod preview;
pub mod state;
pub mod task;
pub mod throttle;

pub use error::{DiskError, PipelineError, ALL_CODES};
pub use listing::{ListingProbe, ModeProbe};
pub use options::{
    ContentSwitches, DownloadOptions, ListingFilters, OptionsSource, QualityChoice,
    SettingsOptionsSource,
};
pub use preview::PreviewCard;
pub use state::{
    ParsedTargetDto, RunFinished, RunId, WorkEngine, WorkOutcome, WorkRun, WorkRunSnapshot,
    WorkStatus,
};
pub use task::{
    FollowingAuthorSelection, FollowingPage, ItemId, ItemRecord, ItemState, ListTaskStart,
    RunRecord, RunState, RunStats, SpawnOutcome, TaskAccountBindings, TaskId, TaskModelError,
    TaskModelStore, TaskRecord, TaskState, TriggerKind,
};
pub use throttle::{
    validate_concurrency, Access, BackoffDirective, ConcurrencyGate, InvalidConcurrency,
    DEFAULT_CONCURRENCY, MAX_CONCURRENCY, MIN_CONCURRENCY,
};
