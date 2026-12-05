//! The single-work pipeline (T 1.8, FR-DL-01): the acquisition context's
//! job orchestration from a pasted link to a registered library entry.
//!
//! ```text
//! 解析 → 采集 → 付费/DRM 检测 → 下载 → 登记
//! ```
//!
//! Since T 2.1 the same execution drives the task model: the pipeline
//! reports its phase boundaries to the run's [`RunLedger`] (run
//! `queued → running`, the item's §3.3 states, the terminal judgment),
//! so every J1 paste is one Task/Run/Item triple in the store — the
//! hub's snapshots and the durable rows describe the same run.
//!
//! * **解析** — the adapter registry routes the pasted text to its
//!   platform and parses it into a target (FR-DL-01-A1; short-link
//!   expansion lives inside the adapter).
//! * **采集** — the platform adapter collects the work's normalized
//!   [`WorkMeta`]. The paid/DRM gate is deliberately *before* this
//!   module: the adapter already refuses paid and DRM-marked content
//!   in the metadata layer, so the pipeline only ever *consumes* the
//!   standardized [`AdapterError`] and maps it to its own terminal
//!   `failed{code}` state (FR-DL-11 — rejected, never retried).
//! * **下载** — the plan the options snapshot selects (content
//!   switches, quality tier, watermark-first candidates) streams to
//!   disk through the T 1.5 downloader, file by file (单作品并发度 1),
//!   with FB-01-throttled byte progress flowing into the run state.
//!   The `{work}_data.json` write (when the metadata switch is on) is
//!   a local file write, not a download: it happens after the last
//!   planned download and before registration, inside the same
//!   `downloading`→`registering` phase boundary — no phase of the run's
//!   state machine is spent on it (the write is a fast local one; a
//!   dedicated phase would be progress noise for a sub-100ms step).
//! * **登记** — the T 1.7 library store registers the finished files
//!   (SQLite + Manifest, INV-LIB-05 order), with the adapter's audit
//!   payload and the download facts (actual tier, watermark mark —
//!   migration 003) retained on the entry.
//!
//! Everything awaits; the blocking pieces (SQLite reads/writes) go
//! through `spawn_blocking`, so nothing here runs on a renderer thread
//! (AGENTS.md red line).
//!
//! # Ownership of the mappings
//!
//! T 1.6/T 1.7 left the boundary mappings here on purpose: the
//! `WorkMeta` → [`NameInput`] mapping (platform contract → naming
//! vocabulary) and the `WorkMeta` → [`RegisterInput`] mapping (files
//! plus audit retention). The storage layer keeps no dependency on the
//! platform layer.
//!
//! # Quality selection (FR-DL-09) and watermark preference (FR-DL-10)
//!
//! Adapters deliver every quality tier of a video stream as separate
//! [`MediaResource`] entries — all mirrors of one tier, unwatermarked
//! ones first. The pipeline picks **one tier** per video channel
//! (never mixing tiers — mirrors of one tier are byte-identical, tiers
//! are not) and hands the chosen tier's whole candidate list to the
//! downloader for failover: the default takes the highest tier, a
//! preferred-but-missing tier falls back to the next-highest available
//! one, and the tier actually served is recorded in the run outcome
//! and the metadata JSON (FR-DL-09-A2's 实际档位). The
//! unwatermarked-preference half needs no pipeline logic: the
//! adapter's ordering already puts the unwatermarked mirrors first and
//! the downloader takes the first candidate that works
//! (FR-DL-10-A1); a watermarked-only work registers with the watermark
//! mark recorded (FR-DL-10-A2).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Local;
use tokio::sync::mpsc;

use crate::core::acquisition::error::{DiskError, PipelineError};
use crate::core::acquisition::options::{DownloadOptions, QualityChoice};
use crate::core::acquisition::state::{
    LibraryEntryCreated, ParsedTargetDto, RunHub, RunId, WorkOutcome, WorkStatus,
};
use crate::core::acquisition::task::{ItemState, RunLedger};
use crate::core::acquisition::throttle::PlatformBreakers;
use crate::platform::contract::{
    AdapterSession, MediaKind, MediaResource, ParsedTarget, TargetKind, TargetRef, WorkId,
    WorkMeta, WorkType,
};
use crate::platform::{AdapterError, AdapterRegistry};
use crate::storage::download::{
    DownloadError, DownloadRequest, IoStage, ProgressEvent, StreamingDownloader,
};
use crate::storage::library::{
    LibraryStore, RawAuditJson, RegisterFile, RegisterInput, RegisterOutcome, StoredFile,
};
use crate::storage::naming::{
    AuthorDirStyle, ListMode, NameInput, NamingConfig, NamingEngine, WorkDir, WorkKind,
};

/// The single-work pipeline: one run's orchestration, holding the frozen
/// options snapshot it executes on. Constructed by the engine (which
/// samples the snapshot at creation); [`SingleWorkPipeline::run`] is the
/// spawned task body.
pub(crate) struct SingleWorkPipeline {
    /// The run table + event channel this run reports through.
    pub(crate) hub: Arc<RunHub>,
    /// The adapter registry (parsing + metadata collection).
    pub(crate) registry: Arc<AdapterRegistry>,
    /// The pooled streaming downloader (T 1.5).
    pub(crate) downloader: Arc<StreamingDownloader>,
    /// The library store (T 1.7 registration).
    pub(crate) library: Arc<LibraryStore>,
    /// The engine's per-platform breaker map (T 2.3, TSK-11/12): the
    /// listing walk's page fetches consult it (ladder waits + circuit
    /// refusal). Item executions carry it for construction uniformity
    /// but do not consult it (the item path's recovery is the retry
    /// primitive — see `throttle`'s module docs for the boundary).
    pub(crate) throttle: Arc<PlatformBreakers>,
    /// The frozen options snapshot (配置快照, UL #10).
    pub(crate) options: DownloadOptions,
    /// The run's task-model ledger (T 2.1): the run/item row transitions
    /// driven at this pipeline's phase boundaries.
    pub(crate) ledger: RunLedger,
    /// The run's cooperative cancellation flag ([`WorkEngine::cancel_run`]
    /// sets it; the pipeline checks it at phase and file boundaries).
    pub(crate) cancel: Arc<AtomicBool>,
    /// The run's mode layer (登记来源, T 2.2): which list this run
    /// collects from — `post` for single works and the posts listing
    /// (its 合集/音乐页 variants), `like` / `collect` for the behavior
    /// listings. Drives the naming engine's mode directory and the
    /// registration's mode column; derived from the task's target kind.
    pub(crate) mode: ListMode,
    /// The per-run `redownload_missing` sample (T 2.5, TSK-14): the
    /// fork the **batch listing walk's** fetch-boundary dedup takes for
    /// a work whose library entry exists but whose file is missing —
    /// `true` re-downloads at the same path (FR-LB-07-A2), `false`
    /// skips. Sampled once per spawned run by the engine (live-read,
    /// deliberately outside the frozen snapshot — see
    /// `OptionsSource::redownload_missing`); the single-work journey
    /// never reads it.
    pub(crate) redownload_missing: bool,
    /// The account session supply (T 3.4): the engine's port the
    /// account-bound run consults at its start (A2's execution gate).
    /// Carried per pipeline so the per-item pipelines (the batch walk
    /// constructs them) share the engine's source without a registry
    /// detour.
    pub(crate) sessions: Arc<dyn crate::account::RunSessionSource>,
    /// The run's account binding (T 3.4, FR-AC-07): the task row's
    /// `account_id`, threaded by the executor construction — `None`
    /// for every public-caliber run (no gate, no session).
    pub(crate) account: Option<String>,
    /// The unsealed session this run's adapter requests carry (T 3.4,
    /// the `provide_session` contract): set once at the run's start
    /// when the binding's gate passed; `None` otherwise. The
    /// redacted-Debug [`AdapterSession`] view (INV-ACC-01); per-item
    /// pipelines clone it so every item's metadata fetch rides the
    /// same login.
    pub(crate) session: Option<AdapterSession>,
}

impl SingleWorkPipeline {
    /// Whether the run's cancellation flag is set.
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// The spawned task body of a fresh run: marks the run `running`,
    /// gates the account binding (T 3.4), runs the shared parse head,
    /// then routes the journey — a task whose stored kind is a listing
    /// kind (created through `create_list_task`, the J2 flow — its
    /// target resolved at creation) flows the T 2.2 batch listing
    /// pipeline ([`super::listing`], 翻页发现作品 → 建 Item → 逐项执行 →
    /// Run 终态汇总); everything else flows the single-work journey,
    /// whose M1 guard refuses a list-kind parse run-level
    /// (`deferred_target`) — the J1 entry never silently starts a batch.
    pub(crate) async fn run(mut self, run_id: RunId, url: String) {
        // queued → running. A ledger failure here is a storage fault —
        // surfaced like a pipeline failure (a readable failed run)
        // instead of a hang.
        if let Err(error) = self.ledger.run_started().await {
            tracing::warn!(
                run_id,
                error = %error,
                "the run could not be started in the task model"
            );
            self.hub
                .fail(run_id, PipelineError::from(error).code().to_owned());
            return;
        }
        // — T 3.4, the account binding's execution gate (A2 / ACC-02) —
        // the run-start check: an expired/aborted/logging-in (or
        // deleted) bound account blocks the run run-level with
        // `login_expired` — 复用既有路径, never a silent retry; a pass
        // leaves the unsealed session on the pipeline for the adapter
        // requests (the provide_session contract). The unseal happens
        // here, after the concurrency gate released the run — the
        // credential exists in memory for exactly the execution body
        // (INV-ACC-01).
        if let Some(account_id) = self.account.clone() {
            let gate = self.sessions.provide_session(&account_id).await;
            match gate {
                Ok(crate::account::RunSession::Ready { session, .. }) => {
                    self.session = Some(session);
                }
                Ok(refused @ crate::account::RunSession::NotUsable { .. })
                | Ok(refused @ crate::account::RunSession::Missing { .. }) => {
                    let (code, why) = match &refused {
                        crate::account::RunSession::NotUsable { account_id, status } => (
                            "login_expired",
                            format!(
                                "the bound account {account_id} is {} — the run blocks",
                                status.code()
                            ),
                        ),
                        // A deleted binding is an account-less session:
                        // the same login_expired lane (the UI's rebind
                        // or the account page's cleanup owns the row).
                        crate::account::RunSession::Missing { account_id } => (
                            "login_expired",
                            format!("the bound account {account_id} no longer exists"),
                        ),
                        crate::account::RunSession::Ready { .. } => unreachable!(),
                    };
                    tracing::warn!(run_id, code, "{why}");
                    if let Err(error) = self.ledger.fail_run_level(code).await {
                        tracing::warn!(
                            run_id,
                            error = %error,
                            "the run-level block failed to persist"
                        );
                    }
                    self.hub.fail(run_id, code.to_owned());
                    return;
                }
                Err(error) => {
                    // An infra fault (store/unseal/pool) is not a login
                    // verdict — the run blocks with the account
                    // surface's own code instead.
                    tracing::warn!(
                        run_id,
                        error = %error,
                        "the session supply failed; the run blocks (account_unavailable)"
                    );
                    let code = "account_unavailable";
                    if let Err(block_error) = self.ledger.fail_run_level(code).await {
                        tracing::warn!(
                            run_id,
                            error = %block_error,
                            "the run-level block failed to persist"
                        );
                    }
                    self.hub.fail(run_id, code.to_owned());
                    return;
                }
            }
        }
        // — 解析 — the shared head of both journeys: resolve the pasted
        // input, then route by the task's stored kind — read BEFORE
        // this run's resolution (the J1 single-work journey resolves
        // inside its own flow; resolving first would flip a J1 paste of
        // an author link into the listing journey). The account kinds
        // never reach the parse (no URL derives them): the task row's
        // resolved target — kind plus platform — IS the identity.
        let stored_kind = self.ledger.target_kind().await.ok().flatten();
        if stored_kind.is_some_and(|kind| kind.is_account_kind()) {
            // The account journey (J3, T 3.4): synthesize the target
            // from the task row's resolution — the adapter registry
            // resolves the stored platform spelling onto the platform
            // id the contract type carries.
            let resolved = self.ledger.resolved_target().await.ok().flatten();
            let kind = stored_kind.expect("the dispatch guard just proved the kind");
            let platform = match resolved
                .as_ref()
                .map(|target| target.platform.clone())
                .and_then(|platform| {
                    self.registry
                        .find(&platform)
                        .map(|adapter| adapter.platform())
                }) {
                Some(platform) => platform,
                None => {
                    // A bound task whose platform lost its adapter (a
                    // registry change between creation and run) — the
                    // recognized-but-wrong-shape refusal.
                    tracing::warn!(
                        run_id,
                        kind = kind.code(),
                        "the bound task's platform has no adapter; the run blocks"
                    );
                    let code = "unsupported_link";
                    if let Err(error) = self.ledger.fail_run_level(code).await {
                        tracing::warn!(
                            run_id,
                            error = %error,
                            "the run-level block failed to persist"
                        );
                    }
                    self.hub.fail(run_id, code.to_owned());
                    return;
                }
            };
            let target = ParsedTarget {
                platform,
                kind,
                reference: TargetRef::Account,
            };
            self.hub.update(run_id, |run| {
                run.parsed = Some(ParsedTargetDto::of(&target))
            });
            super::listing::run_batch(self, run_id, &url, target).await;
            return;
        }
        self.set_phase(run_id, WorkStatus::Parsing);
        let target = match self.registry.parse_url(&url).await {
            Ok(target) => target,
            Err(error) => {
                self.settle(run_id, &url, Err(PipelineError::from(error)))
                    .await;
                return;
            }
        };
        self.hub.update(run_id, |run| {
            run.parsed = Some(ParsedTargetDto::of(&target))
        });
        if stored_kind.is_some_and(|kind| kind.is_list_kind()) {
            // The listing journey (J2): the task row was resolved at
            // creation — the stored kind is the mode selection (and the
            // variant tasks' `author_posts`); the batch walk owns its
            // own settle.
            super::listing::run_batch(self, run_id, &url, target).await;
            return;
        }
        let outcome = self.execute_single(run_id, &target).await;
        self.settle(run_id, &url, outcome).await;
    }

    /// The spawned task body of a retried item (T 2.1, FR-SC-01-A2):
    /// the run is already reopened (`running`) and the item already
    /// backjumped to `fetching_meta`; only the item's execution runs.
    pub(crate) async fn run_retry(self, run_id: RunId, platform: String, work_id: WorkId) {
        let outcome = self.execute_item(run_id, &platform, &work_id).await;
        self.settle(run_id, &platform, outcome).await;
    }

    /// Lands an execution's outcome — the shared tail of both executor
    /// bodies: the item's terminal state (§3.3), the hub terminal, and
    /// the run's terminal judgment (§3.2).
    async fn settle(
        &self,
        run_id: RunId,
        source: &str,
        outcome: Result<(Vec<StoredFile>, WorkOutcome), PipelineError>,
    ) {
        match outcome {
            Ok((files, result)) => {
                tracing::info!(
                    run_id,
                    source = %source,
                    register = result.register,
                    "single-work pipeline finished"
                );
                // The item's terminal from the registration outcome
                // (§3.3): a created entry succeeds; an idempotent
                // repeat (`skipped`) or a conflicting registration
                // (`conflict` — INV-LIB-01: the stored entry wins,
                // nothing written) leaves the item `skipped`.
                let item_state = if result.register == "created" {
                    ItemState::Succeeded
                } else {
                    ItemState::Skipped
                };
                if let Err(error) = self.ledger.item_terminal(item_state, None).await {
                    tracing::warn!(
                        run_id,
                        error = %error,
                        "the item's terminal state failed to persist"
                    );
                }
                self.hub.finish(run_id, files, result);
                self.judge_run(run_id).await;
            }
            Err(PipelineError::Cancelled) => {
                // cancel_run already wrote `running → cancelled` and set
                // the flag; the executor only unwinds. No item
                // transition, no judgment — the items keep the state
                // they stopped at (§3.2: cancelled is user action, not
                // an item-driven terminal). The hub gets its terminal.
                tracing::info!(run_id, "single-work pipeline cancelled");
                self.hub
                    .fail(run_id, PipelineError::Cancelled.code().to_owned());
            }
            Err(error) => {
                tracing::warn!(
                    run_id,
                    source = %source,
                    code = error.code(),
                    error = %error,
                    "single-work pipeline failed"
                );
                // §3.3's 分流: the retryable bucket (ERR-01) lands the
                // item `failed` (可重试), everything final lands it
                // `rejected` (不可重试 — paid/DRM/合规拒绝/deleted, and
                // the local disk family). A pre-item failure (the parse
                // or the single-work gate) closes the run as a run-level
                // block instead (fail_run knows whether an item exists).
                let item_terminal = if error.is_retryable() {
                    ItemState::Failed
                } else {
                    ItemState::Rejected
                };
                if let Err(ledger_error) = self.ledger.fail_run(error.code(), item_terminal).await {
                    tracing::warn!(
                        run_id,
                        error = %ledger_error,
                        "the failed run's task-model rows failed to persist"
                    );
                }
                self.hub.fail(run_id, error.code().to_owned());
            }
        }
    }

    /// Runs the terminal judgment if the run is ready (the ledger's
    /// `finish_run_if_ready` is the gate: only a `running` run with all
    /// items terminal judges; a cancelled run is left alone).
    async fn judge_run(&self, run_id: RunId) {
        match self.ledger.finish_run_if_ready().await {
            Ok(Some(terminal)) => {
                tracing::info!(run_id, ?terminal, "run judged terminal");
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    run_id,
                    error = %error,
                    "the run's terminal judgment failed to persist"
                );
            }
        }
    }

    /// The single-work journey after the shared parse head: guard the
    /// parse to a single work **first**, then resolve the task's
    /// target, discover the run's item, and execute it. A list-kind
    /// parse — a J1 paste of an author homepage or a 合集/音乐页
    /// variant — lands the M1 run-level refusal (`deferred_target`):
    /// the J1 journey is single-work only, and the listing journey's
    /// entry is the J2 creation flow (T 2.6).
    ///
    /// **The guard precedes the resolution on purpose (T 2.2 review
    /// ruling)**: a refused task must never persist a list-kind
    /// target, because the journey router dispatches on the task row's
    /// stored kind — a persisted listing target would flip the task's
    /// re-execution into the batch walk, silently paging the author
    /// with the J1 paste's default snapshot (no probe, no filters, no
    /// mode selection). Unresolved, the refused task re-runs the
    /// single-work journey and refuses again, every time.
    ///
    /// Returns the registered files plus the outcome facts on success;
    /// the mapped [`PipelineError`] on failure.
    async fn execute_single(
        &self,
        run_id: RunId,
        target: &ParsedTarget,
    ) -> Result<(Vec<StoredFile>, WorkOutcome), PipelineError> {
        // The single-work guard, BEFORE the resolution (see the module
        // docs above).
        if target.kind != TargetKind::SingleWork {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        }
        let TargetRef::Work { work_id } = &target.reference else {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        };
        // T 2.1: the parse resolves the persistent intent's target —
        // the task row keeps the identity (target kind, platform, work
        // or author id) the run discovered. First resolution wins: a
        // list task created with its selected mode (T 2.2
        // `create_list_task`) keeps that mode — a homepage re-parse
        // never clobbers the J2 tab choice.
        self.ledger.resolve_target(target).await?;
        // T 2.1: the discovered work is the run's item — one row,
        // retried in place (重试不新建 Run). The item enters
        // `fetching_meta` before the collection starts.
        self.ledger
            .item_discovered(target.platform.as_str(), work_id.as_str())
            .await?;
        self.ledger.item_started().await?;
        self.execute_item(run_id, target.platform.as_str(), work_id)
            .await
    }

    /// One item's execution (采集 → 命名 → 下载 → 登记) — the unit the
    /// single-work path enters after discovery, the retry path
    /// re-enters after the backjump, and **the T 2.2 batch listing
    /// pipeline drives per discovered work** ([`super::listing`]
    /// constructs one pipeline per item with a preset ledger — the
    /// exact shape the retry path uses). Both callers leave the item
    /// `fetching_meta`; the item moves to `downloading` once the plan
    /// is built.
    pub(crate) async fn execute_item(
        &self,
        run_id: RunId,
        platform: &str,
        work_id: &WorkId,
    ) -> Result<(Vec<StoredFile>, WorkOutcome), PipelineError> {
        // — 采集（付费/DRM 已在适配器层拒绝；这里的错误消费即映射为终态）—
        self.set_phase(run_id, WorkStatus::Fetching);
        if self.cancelled() {
            return Err(PipelineError::Cancelled);
        }
        let Some(adapter) = self.registry.find(platform) else {
            // Unreachable on the run path (the parse claimed the
            // adapter); a retried item whose platform lost its adapter
            // (the app's registry changed between runs) fails as
            // `unsupported_link` — the work is no longer collectable.
            return Err(PipelineError::Adapter(AdapterError::UnsupportedLink {
                url: platform.to_owned(),
            }));
        };
        // T 3.4 (provide_session contract): the run's session rides the
        // meta fetch — an account-bound run's items collect as the
        // login; the anonymous runs pass `None` unchanged.
        let meta = adapter
            .fetch_work_meta(work_id, self.session.as_ref())
            .await?;

        // — 命名 + 落盘计划 —
        let naming = NamingEngine::new(NamingConfig {
            library_root: self.library.library_root().to_path_buf(),
            template: self.options.naming_template.clone(),
            author_style: AuthorDirStyle::default(),
            group_by_mode: true,
        })?;
        let work_dir = naming.work_dir(&name_input(&meta, self.mode))?;
        tokio::fs::create_dir_all(&work_dir.full_path)
            .await
            .map_err(|source| {
                PipelineError::from(DownloadError::Io {
                    stage: IoStage::CreateDir,
                    source,
                })
            })?;
        let plan = self.build_plan(&meta, &work_dir);
        // T 2.1: the plan is built — the item enters `downloading`
        // (§3.3's 判重检查通过 edge; the M1 flow's dedup happens at
        // registration — see the task model's module docs).
        self.ledger.item_downloading().await?;

        // — 下载（逐文件，单作品并发度 1）—
        let count = plan.items.len() as u32;
        let mut files: Vec<RegisterFile> = Vec::new();
        for (index, item) in plan.items.iter().enumerate() {
            // cancel_run takes effect at file boundaries (a mid-file
            // interruption instead survives as a `.part` prefix the item
            // retry resumes via Range — T 2.4's TSK-18, not a cancel
            // path).
            if self.cancelled() {
                return Err(PipelineError::Cancelled);
            }
            let (progress_tx, mut progress_rx) = mpsc::channel::<ProgressEvent>(64);
            let hub = Arc::clone(&self.hub);
            let file = item.name.clone();
            let snapshot_index = index as u32 + 1;
            let forwarder = tokio::spawn(async move {
                // FB-01: the downloader already merged these to ≥100ms
                // spacing; each one lands in the run state as it
                // arrives (cumulative snapshots — a dropped event is
                // caught up by the next).
                while let Some(event) = progress_rx.recv().await {
                    hub.update(run_id, |run| {
                        run.status = WorkStatus::Downloading {
                            file: file.clone(),
                            index: snapshot_index,
                            count,
                            downloaded: event.downloaded,
                            total: event.total,
                        };
                    });
                }
            });
            let download = self
                .downloader
                .download(
                    DownloadRequest {
                        candidates: item.candidates.clone(),
                        target: item.target.clone(),
                        expected_size: None,
                    },
                    Some(progress_tx),
                )
                .await;
            // The progress sender dropped when `download` returned, so
            // the forwarder drains its buffered events and ends; settle
            // it before proceeding so no stale progress snapshot can
            // overwrite a later phase (or the terminal state).
            let _ = forwarder.await;
            let outcome = download?;
            files.push(RegisterFile {
                path: item.target.clone(),
                size: outcome.total_bytes,
            });
        }

        // — 元数据 JSON（含实际档位与水印标记）—
        if self.options.switches.metadata_json {
            let document = metadata_document(&meta, &plan, &files);
            let text = serde_json::to_string_pretty(&document)
                .expect("a flat JSON value serializes infallibly");
            let path = work_dir
                .full_path
                .join(format!("{}_data.json", work_dir.work));
            tokio::fs::write(&path, text.as_bytes())
                .await
                .map_err(|source| {
                    PipelineError::from(DownloadError::Io {
                        stage: IoStage::WritePart,
                        source,
                    })
                })?;
            files.push(RegisterFile {
                path,
                size: text.len() as u64,
            });
        }

        // Refusal before registration: the switches selected content
        // the work does not carry (e.g. cover on for a work with no
        // cover address, every selected kind absent) — a readable
        // rejection instead of the registration's own `NoFiles`
        // surfacing as a misleading disk error.
        if files.is_empty() {
            return Err(PipelineError::NoContentAvailable);
        }

        // — 登记（SQLite + Manifest，经 spawn_blocking）—
        // The last cancellation checkpoint: once registration begins the
        // item completes (a cancelled run's late-finishing item simply
        // records its real terminal state; the run row stays cancelled).
        if self.cancelled() {
            return Err(PipelineError::Cancelled);
        }
        self.set_phase(run_id, WorkStatus::Registering);
        let stored = files
            .iter()
            .map(|file| stored_file(&self.library, file))
            .collect();
        let register = self
            .register(&meta, files, plan.actual_quality.clone(), plan.watermarked)
            .await?;
        if register == RegisterOutcome::Created {
            // T 2.8: the `library_entry_created` domain event (feedback
            // §5), announced at the registration point — the moment the
            // three layers agree. Phase 1 defined no such event; this is
            // the emit site the library browse's auto-refresh listens
            // to. `Skipped`/`Conflict` announce nothing (no new card).
            self.hub.announce_entry(LibraryEntryCreated {
                platform: meta.platform.as_str().to_owned(),
                work_id: meta.work_id.as_str().to_owned(),
            });
        }
        let outcome = WorkOutcome {
            register: register_code(register),
            actual_quality: plan.actual_quality.clone(),
            watermarked: plan.watermarked,
        };
        Ok((stored, outcome))
    }

    /// Applies one phase transition and publishes it.
    fn set_phase(&self, run_id: RunId, status: WorkStatus) {
        self.hub.update(run_id, |run| run.status = status);
    }

    /// Registers the finished files (INV-LIB-05 steps 4 + 5). The
    /// library's SQLite and file work is blocking — the call runs on
    /// the blocking pool, never the async worker.
    async fn register(
        &self,
        meta: &WorkMeta,
        files: Vec<RegisterFile>,
        actual_quality: Option<String>,
        watermarked: bool,
    ) -> Result<RegisterOutcome, PipelineError> {
        let input = register_input(
            meta,
            files,
            actual_quality,
            watermarked,
            self.mode,
            // T 3.4: the 登记来源 audit (library model §1.1) — which
            // account's login collected the work, when one did.
            self.account.as_deref(),
        );
        let library = Arc::clone(&self.library);
        tokio::task::spawn_blocking(move || library.register_work(&input))
            .await
            .map_err(|err| PipelineError::Disk(DiskError::Task(err.to_string())))?
            .map_err(PipelineError::from)
    }

    // -----------------------------------------------------------------------
    // The download plan (内容开关 + 画质选择 + 无水印优先)
    // -----------------------------------------------------------------------

    /// Builds the file plan the options snapshot selects: which files to
    /// download, under which names in the work directory, with which
    /// candidate URLs — plus the actual-quality / watermark facts the
    /// outcome and the metadata JSON record.
    fn build_plan(&self, meta: &WorkMeta, work_dir: &WorkDir) -> Plan {
        let switches = self.options.switches;
        let base = work_dir.work.as_str();
        let mut items: Vec<PlannedItem> = Vec::new();
        let mut actual_quality: Option<String> = None;
        let mut watermarked = false;

        // Primary media — gated by the video switch: the main video of a
        // video work, the images (and live-photo videos) of a gallery
        // work (the switch means "the work's content" for both shapes).
        // The watermark mark aggregates across *every* selected primary
        // channel — video tiers and gallery images alike (FR-DL-10-A2:
        // an all-watermarked gallery registers with the mark too).
        if switches.video {
            for primary in primary_media(meta) {
                let mut candidates = primary.resources;
                if primary.kind == MediaKind::Video {
                    if let Some(tier) = select_tier_among(&candidates, &self.options.quality) {
                        if actual_quality.is_none() {
                            actual_quality = tier.quality.map(str::to_owned);
                        }
                        candidates = tier.candidates;
                    }
                }
                watermarked |= candidates.iter().any(|resource| resource.watermarked);
                let ext = match primary.kind {
                    MediaKind::Video => "mp4",
                    _ => "jpg",
                };
                let name = match primary.number {
                    Some(number) => format!("{base}_{number}.{ext}"),
                    None => format!("{base}.{ext}"),
                };
                items.push(PlannedItem {
                    target: work_dir.full_path.join(&name),
                    name,
                    candidates: candidates
                        .iter()
                        .map(|resource| resource.url.clone())
                        .collect(),
                });
            }
        }

        // Cover (封面): `{base}_cover.jpg`.
        if switches.cover {
            if let Some(url) = &meta.cover_url {
                items.push(PlannedItem {
                    target: work_dir.full_path.join(format!("{base}_cover.jpg")),
                    name: format!("{base}_cover.jpg"),
                    candidates: vec![url.clone()],
                });
            }
        }

        // Music (音乐): the first audio resource — `{base}_music.{ext}`
        // (M1 works carry one track; a second is a Phase 2 concern).
        if switches.music {
            if let Some(resource) = meta.media.iter().find(|r| r.kind == MediaKind::Audio) {
                let ext = url_extension(&resource.url, "mp3");
                let name = format!("{base}_music.{ext}");
                items.push(PlannedItem {
                    target: work_dir.full_path.join(&name),
                    name,
                    candidates: vec![resource.url.clone()],
                });
            }
        }

        // Avatar (头像): `{base}_avatar.{ext}`.
        if switches.avatar {
            if let Some(url) = &meta.author.avatar_url {
                let ext = url_extension(url, "jpg");
                let name = format!("{base}_avatar.{ext}");
                items.push(PlannedItem {
                    target: work_dir.full_path.join(&name),
                    name,
                    candidates: vec![url.clone()],
                });
            }
        }

        Plan {
            items,
            actual_quality,
            watermarked,
        }
    }
}

// ---------------------------------------------------------------------------
// Plan types
// ---------------------------------------------------------------------------

/// One planned download: a file name inside the work directory, its
/// absolute target path, and its ordered candidate URLs (the adapter's
/// ordering — unwatermarked mirrors first).
struct PlannedItem {
    name: String,
    target: PathBuf,
    candidates: Vec<String>,
}

/// One gallery primary-media channel while planning: an image (a single
/// candidate), or one live-photo video channel (its full tier list,
/// grouped by the position the adapter assigns).
struct PrimaryChannel<'a> {
    kind: MediaKind,
    /// The file's number suffix inside the work directory, when there
    /// is more than one primary file.
    number: Option<u32>,
    resources: Vec<&'a MediaResource>,
}

/// The built download plan: the files to download plus the selection
/// facts the outcome records.
struct Plan {
    /// The downloadable files, in registration order.
    items: Vec<PlannedItem>,
    /// The video tier actually selected (FR-DL-09-A2 实际档位).
    actual_quality: Option<String>,
    /// Whether any selected primary stream is watermarked (FR-DL-10-A2).
    watermarked: bool,
}

/// The work's primary media as download channels: one main-video channel
/// for a video work (its full tier list), or — for a gallery — its images
/// in work order followed by its live-photo video channels (one channel
/// per position, first-appearance order). The position-based numbering
/// keeps the file names stable regardless of this collection order.
///
/// `number` is `None` for a lone primary file (`{base}.mp4` /
/// `{base}.jpg`), the adapter's position otherwise (unique per kind —
/// a live video shares its image's number; within a kind, missing or
/// colliding positions get the smallest unused fallback).
fn primary_media<'a>(meta: &'a WorkMeta) -> Vec<PrimaryChannel<'a>> {
    match meta.work_type {
        WorkType::Video => {
            let resources: Vec<&MediaResource> = meta
                .media
                .iter()
                .filter(|resource| resource.kind == MediaKind::Video)
                .collect();
            (!resources.is_empty())
                .then_some(PrimaryChannel {
                    kind: MediaKind::Video,
                    number: None,
                    resources,
                })
                .into_iter()
                .collect()
        }
        WorkType::ImageGallery | WorkType::Image => {
            // One channel per image; live videos group by position.
            let mut channels: Vec<PrimaryChannel<'a>> = Vec::new();
            let mut video_positions: Vec<Option<u32>> = Vec::new();
            for resource in &meta.media {
                match resource.kind {
                    MediaKind::Image => channels.push(PrimaryChannel {
                        kind: MediaKind::Image,
                        number: resource.position,
                        resources: vec![resource],
                    }),
                    MediaKind::Video => {
                        if !video_positions.contains(&resource.position) {
                            video_positions.push(resource.position);
                        }
                    }
                    MediaKind::Audio => {}
                }
            }
            for position in video_positions {
                let resources: Vec<&MediaResource> = meta
                    .media
                    .iter()
                    .filter(|resource| {
                        resource.kind == MediaKind::Video && resource.position == position
                    })
                    .collect();
                channels.push(PrimaryChannel {
                    kind: MediaKind::Video,
                    number: position,
                    resources,
                });
            }
            // A lone primary file keeps the un-numbered name; otherwise
            // every channel gets a number (its position when free, else
            // the smallest unused one). Numbers are unique per *kind*,
            // not overall: the adapter deliberately pairs a live video
            // with its image's number (a different extension), and that
            // pairing is a feature, not a collision.
            if channels.len() == 1 {
                channels[0].number = None;
            } else {
                let mut used_images: BTreeSet<u32> = BTreeSet::new();
                let mut used_videos: BTreeSet<u32> = BTreeSet::new();
                for channel in &mut channels {
                    // Images and live videos number independently (the
                    // pairing is per kind; audio is never primary media).
                    let taken = match channel.kind {
                        MediaKind::Image => &mut used_images,
                        _ => &mut used_videos,
                    };
                    let number = match channel.number.filter(|p| !taken.contains(p)) {
                        Some(position) => position,
                        None => (1..).find(|candidate| !taken.contains(candidate)).expect(
                            "a u32 counter over a finite channel set always finds a free number",
                        ),
                    };
                    taken.insert(number);
                    channel.number = Some(number);
                }
            }
            channels
        }
    }
}

// ---------------------------------------------------------------------------
// Quality-tier selection (FR-DL-09)
// ---------------------------------------------------------------------------

/// One selectable quality tier: its label and its ordered candidates
/// (the adapter's ordering — unwatermarked mirrors first).
struct VideoTier<'a> {
    quality: Option<&'a str>,
    candidates: Vec<&'a MediaResource>,
}

/// The selected tier among one video channel's resources: the resources
/// are grouped into tiers by their quality label (first-appearance
/// order) and the choice picks one tier — never mixing tiers, because
/// mirrors of one tier are byte-identical and tiers are not. `None`
/// when the channel is empty.
fn select_tier_among<'a>(
    candidates: &[&'a MediaResource],
    choice: &QualityChoice,
) -> Option<VideoTier<'a>> {
    if candidates.is_empty() {
        return None;
    }
    let mut tiers: Vec<VideoTier<'a>> = Vec::new();
    for resource in candidates {
        if let Some(tier) = tiers
            .iter_mut()
            .find(|tier| tier.quality == resource.quality.as_deref())
        {
            tier.candidates.push(resource);
        } else {
            tiers.push(VideoTier {
                quality: resource.quality.as_deref(),
                candidates: vec![resource],
            });
        }
    }
    let index = match choice {
        QualityChoice::Highest => highest_tier(&tiers),
        QualityChoice::Preferred(label) => preferred_tier(&tiers, label),
    };
    Some(tiers.swap_remove(index))
}

/// The index of the highest tier: the greatest numeric label value;
/// ties (and label-less tiers) resolve to the earliest such entry.
fn highest_tier(tiers: &[VideoTier<'_>]) -> usize {
    // The descending index term breaks value ties by preferring the
    // earliest tier (the adapter's first).
    tiers
        .iter()
        .enumerate()
        .max_by_key(|(index, tier)| (tier_value(tier.quality), usize::MAX - index))
        .map(|(index, _)| index)
        .expect("tiers is non-empty")
}

/// The index of the tier matching a preferred label — the exact match
/// when present, else the next-highest available tier below the
/// preferred value, else (everything available is higher) the lowest
/// available tier. Label-less tiers never match a named preference.
fn preferred_tier(tiers: &[VideoTier<'_>], label: &str) -> usize {
    let wanted = label.trim().to_ascii_lowercase();
    if let Some(index) = tiers.iter().position(|tier| {
        tier.quality
            .is_some_and(|q| q.eq_ignore_ascii_case(&wanted))
    }) {
        return index;
    }
    let Some(preferred_value) = tier_value(Some(label)) else {
        return highest_tier(tiers);
    };
    let below = tiers
        .iter()
        .enumerate()
        .filter(|(_, tier)| tier_value(tier.quality).is_some_and(|value| value < preferred_value))
        .max_by_key(|(index, tier)| (tier_value(tier.quality), usize::MAX - index));
    if let Some((index, _)) = below {
        return index;
    }
    // Everything available is above the preference: the lowest tier.
    tiers
        .iter()
        .enumerate()
        .filter(|(_, tier)| tier_value(tier.quality).is_some())
        .min_by_key(|(index, tier)| (tier_value(tier.quality), *index))
        .map(|(index, _)| index)
        .unwrap_or_else(|| highest_tier(tiers))
}

/// The numeric value of a quality label: `"1080p"` → `1080`, `"720p"` →
/// `720`; `None` for a missing or numberless label.
fn tier_value(label: Option<&str>) -> Option<u32> {
    let label = label?.trim().trim_end_matches(['p', 'P']);
    label.parse().ok()
}

// ---------------------------------------------------------------------------
// File naming inside the work directory (data-model tree)
// ---------------------------------------------------------------------------

/// The file extension of a media URL: its last path segment's extension
/// when it is a short alphanumeric run, else the kind's fallback
/// (`mp4` / `jpg` / `mp3`).
fn url_extension(url: &str, fallback: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            parsed
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .and_then(|segment| segment.rsplit_once('.'))
                .map(|(_, ext)| ext.to_ascii_lowercase())
        })
        .filter(|ext| {
            (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or_else(|| fallback.to_owned())
}

// ---------------------------------------------------------------------------
// WorkMeta → NameInput / RegisterInput (the boundary mappings this task owns)
// ---------------------------------------------------------------------------

/// The target kind → mode-layer mapping (T 2.2): which list a run
/// collects from — the single-work journey and the posts listing (its
/// 合集/音乐页 variants) land in `post`, the behavior listings in
/// `like` / `collect` (UL #20 ListMode). The Phase 3 account kinds map
/// onto the behavior modes; the fallback for anything unlistable is
/// the posts layer.
pub(crate) fn list_mode_of(kind: TargetKind) -> ListMode {
    match kind {
        TargetKind::AuthorLikes | TargetKind::MyLikes => ListMode::Like,
        TargetKind::AuthorCollections | TargetKind::MyCollections => ListMode::Collect,
        TargetKind::SingleWork | TargetKind::AuthorPosts | TargetKind::FollowingSelection => {
            ListMode::Post
        }
    }
}

/// `WorkMeta` → `NameInput` (the T 1.6 boundary): the platform
/// contract's vocabulary mapped onto the naming engine's. A single-work
/// download lands in the `post` mode layer; a batch run lands in its
/// listing's mode (T 2.2: 点赞 → `like`, 收藏夹 → `collect`); the
/// fallback date is pinned to the download date for works whose publish
/// time is missing or unusable.
fn name_input(meta: &WorkMeta, mode: ListMode) -> NameInput {
    NameInput {
        platform: meta.platform.as_str().to_owned(),
        work_id: meta.work_id.as_str().to_owned(),
        title: meta.title.clone(),
        author_nickname: meta.author.nickname.clone(),
        author_id: meta.author.author_id.as_str().to_owned(),
        published_at: meta.published_at,
        fallback_date: Some(Local::now().date_naive()),
        work_kind: work_kind(meta.work_type),
        mode,
    }
}

/// `WorkMeta` → `RegisterInput` (the T 1.7 boundary): the normalized
/// metadata plus the finished files, with the adapter's audit payload
/// retained on the entry (原始 JSON 留存审计) and the download facts —
/// the tier actually served (FR-DL-09-A2) and the aggregated watermark
/// mark (FR-DL-10-A2) — carried into the registration (migration 003).
/// The mode column records the listing the work was collected from
/// (T 2.2), matching the directory layer it landed in.
fn register_input(
    meta: &WorkMeta,
    files: Vec<RegisterFile>,
    actual_quality: Option<String>,
    watermarked: bool,
    mode: ListMode,
    account_id: Option<&str>,
) -> RegisterInput {
    RegisterInput {
        platform: meta.platform.as_str().to_owned(),
        work_id: meta.work_id.as_str().to_owned(),
        author_name: meta.author.nickname.clone(),
        author_id: Some(meta.author.author_id.as_str().to_owned()),
        title: meta.title.clone(),
        description: meta.description.clone(),
        published_at: meta.published_at,
        media_type: work_kind(meta.work_type),
        mode: Some(mode),
        account_id: account_id.map(str::to_owned),
        run_id: None,
        raw_json: meta
            .raw_json
            .as_ref()
            .map(|payload| RawAuditJson::new(payload.as_str())),
        actual_quality,
        watermarked,
        files,
    }
}

/// The platform contract's work type onto the naming/storage vocabulary.
fn work_kind(work_type: WorkType) -> WorkKind {
    match work_type {
        WorkType::Video => WorkKind::Video,
        WorkType::ImageGallery => WorkKind::ImageGallery,
        WorkType::Image => WorkKind::Image,
    }
}

/// The registration outcome's stable code.
fn register_code(outcome: RegisterOutcome) -> &'static str {
    match outcome {
        RegisterOutcome::Created => "created",
        RegisterOutcome::Skipped => "skipped",
        RegisterOutcome::Conflict => "conflict",
    }
}

/// One registered file's root-relative storage shape.
fn stored_file(library: &LibraryStore, file: &RegisterFile) -> StoredFile {
    let relative = file
        .path
        .strip_prefix(library.library_root())
        .expect("the pipeline only ever places files below the library root");
    StoredFile {
        path: relative.to_string_lossy().replace('\\', "/"),
        size: file.size,
    }
}

/// The metadata JSON document: the normalized work metadata plus the
/// download facts (actual quality tier, watermark mark) and the finished
/// file list — `{work}_data.json`'s content (the data-model tree's
/// metadata layer).
fn metadata_document(meta: &WorkMeta, plan: &Plan, files: &[RegisterFile]) -> serde_json::Value {
    serde_json::json!({
        "platform": meta.platform.as_str(),
        "work_id": meta.work_id.as_str(),
        "work_type": meta.work_type.code(),
        "title": meta.title,
        "description": meta.description,
        "published_at": meta.published_at,
        "author": {
            "id": meta.author.author_id.as_str(),
            "nickname": meta.author.nickname,
            "avatar_url": meta.author.avatar_url,
        },
        "cover_url": meta.cover_url,
        "media": meta.media.iter().map(|resource| serde_json::json!({
            "kind": resource.kind.code(),
            "url": resource.url,
            "quality": resource.quality,
            "position": resource.position,
            "watermarked": resource.watermarked,
        })).collect::<Vec<_>>(),
        "download": {
            "actual_quality": plan.actual_quality,
            "watermarked": plan.watermarked,
            "files": files.iter().map(|file| serde_json::json!({
                "name": file.path.file_name().map(|name| name.to_string_lossy())
                    .unwrap_or_default(),
                "size": file.size,
            })).collect::<Vec<_>>(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A video resource helper for the selection tables.
    fn video(quality: Option<&str>, watermarked: bool) -> MediaResource {
        MediaResource {
            kind: MediaKind::Video,
            url: format!("https://cdn.example/{quality:?}.mp4"),
            quality: quality.map(str::to_owned),
            position: None,
            watermarked,
        }
    }

    /// `tier_value` table: `<N>p` labels parse; anything else is None.
    #[test]
    fn tier_value_table() {
        assert_eq!(tier_value(Some("1080p")), Some(1080));
        assert_eq!(tier_value(Some("720P")), Some(720));
        assert_eq!(tier_value(Some(" 540p ")), Some(540));
        assert_eq!(tier_value(Some("high")), None);
        assert_eq!(tier_value(None), None);
    }

    /// FR-DL-09-A1: the default choice takes the highest tier — and a
    /// tie resolves to the adapter's first.
    #[test]
    fn highest_choice_picks_the_highest_tier() {
        let tiers: Vec<MediaResource> = vec![
            video(Some("720p"), false),
            video(Some("1080p"), false),
            video(Some("1080p"), false), // a second mirror of the top tier
        ];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        let selected = select_tier_among(&candidates, &QualityChoice::Highest)
            .expect("a tier is always selected");
        assert_eq!(selected.quality, Some("1080p"));
        assert_eq!(selected.candidates.len(), 2, "both mirrors of the tier");
        assert!(selected
            .candidates
            .iter()
            .all(|r| r.quality.as_deref() == Some("1080p")));
    }

    /// FR-DL-09-A2: a missing preferred tier falls back to the
    /// next-highest available one below it.
    #[test]
    fn missing_preferred_tier_falls_back_to_the_next_highest() {
        let tiers: Vec<MediaResource> =
            vec![video(Some("720p"), false), video(Some("540p"), false)];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        let selected =
            select_tier_among(&candidates, &QualityChoice::Preferred("1080p".to_owned()))
                .expect("a fallback tier is selected");
        assert_eq!(
            selected.quality,
            Some("720p"),
            "the highest tier below 1080p"
        );
    }

    /// A preferred tier that exists below higher tiers is served as-is.
    #[test]
    fn existing_preferred_tier_wins_over_higher_available() {
        let tiers: Vec<MediaResource> = vec![
            video(Some("1080p"), false),
            video(Some("720p"), false),
            video(Some("540p"), false),
        ];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        let selected = select_tier_among(&candidates, &QualityChoice::Preferred("720p".to_owned()))
            .expect("the requested tier is selected");
        assert_eq!(selected.quality, Some("720p"));
    }

    /// A preference below every available tier takes the lowest one
    /// (the nearest available), never the highest.
    #[test]
    fn preference_below_everything_takes_the_lowest_tier() {
        let tiers: Vec<MediaResource> =
            vec![video(Some("1080p"), false), video(Some("720p"), false)];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        let selected = select_tier_among(&candidates, &QualityChoice::Preferred("480p".to_owned()))
            .expect("the nearest tier is selected");
        assert_eq!(selected.quality, Some("720p"));
    }

    /// Label-less resources form one unlabeled tier that any choice
    /// selects (nothing to rank).
    #[test]
    fn unlabeled_tiers_select_the_whole_channel() {
        let tiers: Vec<MediaResource> = vec![video(None, false), video(None, false)];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        for choice in [
            QualityChoice::Highest,
            QualityChoice::Preferred("1080p".to_owned()),
        ] {
            let selected =
                select_tier_among(&candidates, &choice).expect("the single tier is selected");
            assert_eq!(selected.quality, None);
            assert_eq!(selected.candidates.len(), 2);
        }
    }

    /// FR-DL-10-A1: the selected tier's candidates keep the adapter's
    /// unwatermarked-first order for the downloader's failover.
    #[test]
    fn selected_candidates_keep_the_adapters_order() {
        let tiers: Vec<MediaResource> =
            vec![video(Some("1080p"), false), video(Some("720p"), false)];
        let candidates: Vec<&MediaResource> = tiers.iter().collect();
        let selected = select_tier_among(&candidates, &QualityChoice::Highest).expect("selected");
        assert_eq!(selected.candidates[0].quality.as_deref(), Some("1080p"));
    }

    /// The URL extension table: real extensions pass through, junk and
    /// query strings fall back to the kind's default.
    #[test]
    fn url_extension_table() {
        assert_eq!(
            url_extension("https://cdn.example/a/video.mp4?sign=x", "mp3"),
            "mp4"
        );
        assert_eq!(url_extension("https://cdn.example/cover.jpg", "jpg"), "jpg");
        assert_eq!(url_extension("https://cdn.example/audio", "mp3"), "mp3");
        assert_eq!(url_extension("https://cdn.example/a.123456", "mp3"), "mp3");
        assert_eq!(url_extension("not a url", "jpg"), "jpg");
    }

    /// Gallery primary channels: images in order, live videos grouped
    /// by position, and the lone-file naming rule.
    #[test]
    fn gallery_primary_channels_group_by_position() {
        let image = |position: u32| MediaResource {
            kind: MediaKind::Image,
            url: format!("https://cdn.example/{position}.jpg"),
            quality: None,
            position: Some(position),
            watermarked: false,
        };
        let live = |position: u32| video(None, false).with_position(position);
        let mut meta = WorkMeta {
            platform: crate::platform::contract::PlatformId::new("test"),
            work_id: crate::platform::contract::WorkId::new("w"),
            work_type: WorkType::ImageGallery,
            author: crate::platform::contract::AuthorMeta {
                author_id: crate::platform::contract::AuthorId::new("a"),
                nickname: "作者".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: None,
            description: None,
            cover_url: None,
            published_at: None,
            media: vec![image(1), live(1), image(2), image(3), live(3)],
            raw_json: None,
        };
        let channels = primary_media(&meta);
        // The images in work order, then one live-video channel per
        // position; the position numbers stay the adapter's own.
        assert_eq!(channels.len(), 5);
        assert_eq!(channels[0].kind, MediaKind::Image);
        assert_eq!(channels[0].number, Some(1));
        assert_eq!(channels[1].kind, MediaKind::Image);
        assert_eq!(channels[1].number, Some(2));
        assert_eq!(channels[2].kind, MediaKind::Image);
        assert_eq!(channels[2].number, Some(3));
        assert_eq!(channels[3].kind, MediaKind::Video);
        assert_eq!(channels[3].number, Some(1), "the live paired with image 1");
        assert_eq!(
            channels[3].resources.len(),
            1,
            "one live-video tier channel per position"
        );
        assert_eq!(channels[4].kind, MediaKind::Video);
        assert_eq!(channels[4].number, Some(3), "the live paired with image 3");
        // A lone image keeps the un-numbered name.
        meta.media = vec![image(1)];
        let channels = primary_media(&meta);
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].number, None);
    }

    /// Test helper extending [`MediaResource`] with a position.
    trait WithPosition {
        fn with_position(self, position: u32) -> Self;
    }

    impl WithPosition for MediaResource {
        fn with_position(mut self, position: u32) -> Self {
            self.position = Some(position);
            self
        }
    }
}
