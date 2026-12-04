//! In-memory run state and the progress event channel (T 1.8 进行中状态
//! 内存态 + 进度事件).
//!
//! M1 keeps no Task/Run/Item persistence (that is Phase 2's queue model):
//! a run lives in [`RunHub`]'s table for as long as the app runs — the
//! single-work journey J1 needs somewhere to read "what is happening with
//! this paste" and somewhere to subscribe to its progress. Runs are
//! capped: the newest [`MAX_RETAINED_RUNS`] terminal runs stay queryable,
//! older ones drop off the front (active runs are never evicted).
//!
//! # Progress events (FB-01)
//!
//! Every state change publishes a full [`WorkRunSnapshot`] on a
//! `tokio` broadcast channel — phase transitions and byte-progress
//! updates alike. Byte updates arrive already throttled: the streaming
//! downloader merges them to ≥100ms spacing before they reach the
//! pipeline (FB-01's rule), so this channel adds no second throttle —
//! it forwards what arrived. Broadcast semantics fit the UI forwarder:
//! a slow consumer that falls behind receives `Lagged` and carries on
//! from the next event (progress snapshots are cumulative), and the
//! terminal `done`/`failed` events of interest always follow.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::broadcast;

use crate::core::acquisition::error::{DiskError, PipelineError};
use crate::core::acquisition::options::{DownloadOptions, OptionsSource};
use crate::core::acquisition::pipeline::SingleWorkPipeline;
use crate::platform::contract::ParsedTarget;
use crate::platform::AdapterRegistry;
use crate::storage::download::StreamingDownloader;
use crate::storage::library::{LibraryStore, StoredFile};

/// A run's identifier — a process-lifetime counter, unique per engine.
pub type RunId = u64;

/// How many finished runs stay queryable; older finished runs drop off
/// the front of the table. Active runs never count against the cap.
const MAX_RETAINED_RUNS: usize = 32;

/// The broadcast channel's capacity: enough depth that a briefly busy
/// consumer does not miss terminal events; overflow is survivable by
/// design (see the module docs).
const EVENT_CHANNEL_CAPACITY: usize = 256;

// ---------------------------------------------------------------------------
// Status and snapshots
// ---------------------------------------------------------------------------

/// One run's phase (进行中状态): the pipeline's state machine from
/// `pending` through the work stages to the terminal pair
/// `done{files}` / `failed{code}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum WorkStatus {
    /// Created, not started yet.
    Pending,
    /// Resolving the pasted link into a target (解析).
    Parsing,
    /// Collecting the work's normalized metadata (采集) — the step the
    /// adapter also uses to refuse paid/DRM content.
    Fetching,
    /// Streaming a file to disk (下载). Byte counts are cumulative for
    /// the current file and arrive FB-01-throttled.
    Downloading {
        /// The current file's base name.
        file: String,
        /// 1-based index of the current file among the planned files.
        index: u32,
        /// How many files the plan holds.
        count: u32,
        /// Bytes on disk for the current file (resume-inclusive).
        downloaded: u64,
        /// The file's total size when known.
        total: Option<u64>,
    },
    /// Registering the work in the library (登记: SQLite + Manifest).
    Registering,
    /// Terminal success: the work's files, root-relative, as registered.
    Done { files: Vec<StoredFile> },
    /// Terminal failure: the stable error code, one-to-one with the
    /// `errors.<code>` i18n keys — the UI renders readable copy from it
    /// and never a blank card.
    Failed { code: String },
}

impl WorkStatus {
    /// Whether this is a terminal phase (`done`/`failed`).
    pub fn is_terminal(&self) -> bool {
        matches!(self, WorkStatus::Done { .. } | WorkStatus::Failed { .. })
    }
}

/// The IPC-shaped projection of a parsed target (解析结果): which
/// platform the link landed on, which target kind, and the identity it
/// carries — the work id of a `single_work` link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedTargetDto {
    /// The claiming platform's id (e.g. `douyin`).
    pub platform: String,
    /// The target kind's stable code (`single_work`, …).
    pub kind: String,
    /// The work id, when the link names a work.
    pub work_id: Option<String>,
    /// The author id, when the link names an author.
    pub author_id: Option<String>,
}

impl ParsedTargetDto {
    /// Projects a parsed target.
    pub fn of(target: &ParsedTarget) -> Self {
        let (work_id, author_id) = match &target.reference {
            crate::platform::contract::TargetRef::Work { work_id } => {
                (Some(work_id.as_str().to_owned()), None)
            }
            crate::platform::contract::TargetRef::Author { author_id } => {
                (None, Some(author_id.as_str().to_owned()))
            }
        };
        Self {
            platform: target.platform.to_string(),
            kind: target.kind.code().to_owned(),
            work_id,
            author_id,
        }
    }
}

/// What the completed download actually produced — the facts the
/// acceptance scenarios pin: which tier was served (FR-DL-09: the
/// fallback's actual quality, recorded here and in the metadata JSON)
/// and whether the served stream was watermarked (FR-DL-10-A2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkOutcome {
    /// The registration outcome's stable code: `created` / `skipped` /
    /// `conflict` (INV-LIB-01's idempotent-repeat vocabulary).
    pub register: &'static str,
    /// The video tier actually served, when the plan selected one.
    pub actual_quality: Option<String>,
    /// Whether any served primary stream was watermarked.
    pub watermarked: bool,
}

/// One run's full in-memory record: the paste, the frozen options
/// snapshot (visible for debugging and the snapshot assertions), the
/// parse result once known, the live status, and the outcome once done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkRun {
    /// The pasted input text, as received.
    pub url: String,
    /// The frozen options snapshot (配置快照, UL #10) — sampled at
    /// creation, never re-read during execution.
    pub options: DownloadOptions,
    /// The parse result, set once the parsing phase succeeds.
    pub parsed: Option<ParsedTargetDto>,
    /// The live phase.
    pub status: WorkStatus,
    /// The outcome, set on the `done` terminal.
    pub outcome: Option<WorkOutcome>,
}

/// The serializable, per-event view of one run — the progress event's
/// payload and the IPC commands' answer shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkRunSnapshot {
    /// The run's identifier.
    pub run_id: RunId,
    /// The pasted input text.
    pub url: String,
    /// The frozen options snapshot.
    pub options: DownloadOptions,
    /// The parse result, once known.
    pub parsed: Option<ParsedTargetDto>,
    /// The live phase.
    pub status: WorkStatus,
    /// The outcome, once done.
    pub outcome: Option<WorkOutcome>,
}

impl WorkRun {
    /// The broadcast/IPC view of this record.
    fn snapshot(&self, run_id: RunId) -> WorkRunSnapshot {
        WorkRunSnapshot {
            run_id,
            url: self.url.clone(),
            options: self.options.clone(),
            parsed: self.parsed.clone(),
            status: self.status.clone(),
            outcome: self.outcome.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// The run table + event hub
// ---------------------------------------------------------------------------

/// The in-memory run table plus the broadcast channel every state
/// change publishes to. Interior mutability over a `std` mutex: every
/// access is short and never awaits while held.
pub(crate) struct RunHub {
    inner: Mutex<RunTable>,
    events: broadcast::Sender<WorkRunSnapshot>,
}

struct RunTable {
    next: RunId,
    runs: HashMap<RunId, WorkRun>,
    /// Insertion order, for oldest-first eviction and stable listing.
    order: VecDeque<RunId>,
}

impl RunHub {
    /// An empty hub.
    pub(crate) fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RunTable {
                next: 0,
                runs: HashMap::new(),
                order: VecDeque::new(),
            }),
            events,
        }
    }

    /// Subscribes to every state snapshot (progress events).
    pub fn subscribe(&self) -> broadcast::Receiver<WorkRunSnapshot> {
        self.events.subscribe()
    }

    /// One run's snapshot; `None` for an unknown (or evicted) id.
    pub fn snapshot(&self, run_id: RunId) -> Option<WorkRunSnapshot> {
        let table = self.inner.lock().expect("run table lock");
        table.runs.get(&run_id).map(|run| run.snapshot(run_id))
    }

    /// Every retained run's snapshot, ascending by run id.
    pub fn snapshots(&self) -> Vec<WorkRunSnapshot> {
        let table = self.inner.lock().expect("run table lock");
        table
            .order
            .iter()
            .filter_map(|id| table.runs.get(id).map(|run| run.snapshot(*id)))
            .collect()
    }

    /// Registers a new run (phase `pending`) and returns its id.
    pub(crate) fn insert(&self, url: &str, options: DownloadOptions) -> RunId {
        let mut table = self.inner.lock().expect("run table lock");
        let run_id = table.next;
        table.next += 1;
        let run = WorkRun {
            url: url.to_owned(),
            options,
            parsed: None,
            status: WorkStatus::Pending,
            outcome: None,
        };
        table.runs.insert(run_id, run);
        table.order.push_back(run_id);
        let snapshot = table.runs[&run_id].snapshot(run_id);
        evict_finished(&mut table);
        drop(table);
        let _ = self.events.send(snapshot);
        run_id
    }

    /// Applies `change` to one run and publishes the updated snapshot.
    /// Unknown ids are a no-op (an evicted run).
    pub(crate) fn update(&self, run_id: RunId, change: impl FnOnce(&mut WorkRun)) {
        let mut table = self.inner.lock().expect("run table lock");
        let Some(run) = table.runs.get_mut(&run_id) else {
            return;
        };
        change(run);
        let snapshot = run.snapshot(run_id);
        drop(table);
        let _ = self.events.send(snapshot);
    }

    /// Terminal success: sets `done{files}` plus the outcome.
    pub(crate) fn finish(&self, run_id: RunId, files: Vec<StoredFile>, outcome: WorkOutcome) {
        self.update(run_id, |run| {
            run.status = WorkStatus::Done { files };
            run.outcome = Some(outcome);
        });
    }

    /// Terminal failure: sets `failed{code}` — the stable code the UI
    /// maps to its `errors.<code>` copy.
    pub(crate) fn fail(&self, run_id: RunId, code: String) {
        self.update(run_id, |run| {
            run.status = WorkStatus::Failed { code };
        });
    }
}

/// Drops the oldest finished runs beyond the retention cap; active runs
/// never count against it.
fn evict_finished(table: &mut RunTable) {
    while table.runs.len() > MAX_RETAINED_RUNS {
        let Some(front) = table.order.front().copied() else {
            break;
        };
        let terminal = table
            .runs
            .get(&front)
            .is_some_and(|run| run.status.is_terminal());
        if !terminal {
            break;
        }
        table.order.pop_front();
        table.runs.remove(&front);
    }
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

/// The acquisition engine's single-work entry (作业编排, context map):
/// owns the adapter registry, the pooled downloader, the library store,
/// and the global-defaults source; runs single-work pipelines as spawned
/// tasks; and publishes their progress on the hub's channel.
///
/// Concurrency: each run executes as its own task with a per-file
/// serial download order (单作品并发度 1) — M1 has no queue and no
/// cross-run gate; registration itself is serialized by the library's
/// own locking.
pub struct WorkEngine {
    /// The adapter registry — shared with the preview entry (same
    /// parse + collect route, no download half).
    pub(crate) registry: Arc<AdapterRegistry>,
    downloader: Arc<StreamingDownloader>,
    library: Arc<LibraryStore>,
    options_source: Arc<dyn OptionsSource>,
    hub: Arc<RunHub>,
}

impl WorkEngine {
    /// Assembles the engine over its collaborators. One engine per
    /// process: the downloader's connection pool is shared for the
    /// app's lifetime (T 1.5's cost note).
    pub fn new(
        registry: Arc<AdapterRegistry>,
        downloader: Arc<StreamingDownloader>,
        library: Arc<LibraryStore>,
        options_source: Arc<dyn OptionsSource>,
    ) -> Self {
        Self {
            registry,
            downloader,
            library,
            options_source,
            hub: Arc::new(RunHub::new()),
        }
    }

    /// Subscribes to every run's progress snapshots (the channel the
    /// IPC layer forwards as `run_progress` events).
    pub fn subscribe(&self) -> broadcast::Receiver<WorkRunSnapshot> {
        self.hub.subscribe()
    }

    /// The configured library root — the base the IPC layer resolves
    /// user-facing reveal requests against (T 1.9's 打开文件夹). Read
    /// only; placement decisions stay inside the pipeline.
    pub fn library_root(&self) -> &std::path::Path {
        self.library.library_root()
    }

    /// One run's snapshot; `None` for an unknown (or evicted) id.
    pub fn run_status(&self, run_id: RunId) -> Option<WorkRunSnapshot> {
        self.hub.snapshot(run_id)
    }

    /// Every retained run's snapshot, ascending by run id — the
    /// "进行中/已完成" query behind the IPC command.
    pub fn run_statuses(&self) -> Vec<WorkRunSnapshot> {
        self.hub.snapshots()
    }

    /// Starts one single-work run (the pipeline entry, J1).
    ///
    /// **配置快照 (FR-DL-08)**: `options: Some(_)` freezes the caller's
    /// value as-is; `None` samples the global defaults **exactly once,
    /// here** — this call is the creation moment, and everything the
    /// spawned pipeline executes reads the frozen copy only. A later
    /// global-defaults edit cannot leak into an already-created run.
    ///
    /// The returned id addresses the run in [`WorkEngine::run_status`]
    /// and the progress events.
    pub async fn start_single_work(
        &self,
        url: &str,
        options: Option<DownloadOptions>,
    ) -> Result<RunId, PipelineError> {
        // The one global-defaults consultation of a run's lifetime. The
        // blocking settings read stays off the async worker.
        let options = match options {
            Some(explicit) => explicit,
            None => self.sample_defaults().await?,
        };
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        let run_id = self.hub.insert(url, options.clone());
        let pipeline = SingleWorkPipeline {
            hub: Arc::clone(&self.hub),
            registry: Arc::clone(&self.registry),
            downloader: Arc::clone(&self.downloader),
            library: Arc::clone(&self.library),
            options,
        };
        let url = url.to_owned();
        tokio::spawn(async move { pipeline.run(run_id, url).await });
        Ok(run_id)
    }

    /// Samples the global defaults through the blocking pool (SQLite
    /// reads never run on the async workers).
    async fn sample_defaults(&self) -> Result<DownloadOptions, PipelineError> {
        let source = Arc::clone(&self.options_source);
        tokio::task::spawn_blocking(move || source.defaults())
            .await
            .map_err(|err| PipelineError::Disk(DiskError::Task(err.to_string())))?
            .map_err(PipelineError::from)
    }
}
