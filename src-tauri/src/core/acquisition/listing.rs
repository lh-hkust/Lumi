//! The batch listing pipeline (T 2.2, FR-DL-02/03/04; T 2.5's
//! incremental cursors and fetch-boundary dedup, FR-LB-07): the batch
//! Run's execution path and the J2-E2 visibility probe — the
//! acquisition context's growth steps over the single-work pipeline.
//!
//! # The batch execution path (翻页发现作品 → 建 Item → 逐项执行 → Run 终态汇总)
//!
//! [`run_batch`] is the listing journey's executor body, entered from
//! [`SingleWorkPipeline::run`](super::pipeline::SingleWorkPipeline::run)
//! when the run's parse yields a list kind. It reuses the T 2.1
//! machinery verbatim — no parallel task-model stack:
//!
//! * **发现** — the adapter's `list_page` walks the listing one
//!   [`PageBatch`] at a time (the contract's ordering caliber: posts by
//!   publish time, likes/collections by behavior time, both descending;
//!   the engine preserves the order verbatim — discovery order = item
//!   row order). Each in-scope work becomes a `run_item` row through
//!   the ledger's **idempotent discovery** (a page re-served after a
//!   retry returns the standing row; FR-DL-02-A1 条目零重复).
//! * **过滤** — the snapshot's listing filters ([`ListingFilters`](super::options::ListingFilters)):
//!   the 数量上限 caps the run's in-scope discoveries — **including
//!   the fetch-boundary skips a re-run produces** (a discovery budget,
//!   not a download budget: a capped re-run over collected works
//!   consumes its slots on skips and stops; pinned by test) — and
//!   stops fetching further pages once reached (the lazy,
//!   page-at-a-time walk); the 时间范围 keeps works whose
//!   `published_at` falls inside the window. A work outside the window
//!   never becomes an item (it is not this run's scope); a work with
//!   no publish time passes (the range cannot judge it — 宁可多查不漏,
//!   same as the cursors' own ruling below).
//! * **判重前移** (T 2.5, TSK-14) — at the fetch boundary, right after a
//!   discovered item enters `fetching_meta`: the library lookup
//!   `(platform, work_id)` plus the on-disk file check. Entry **and**
//!   files present → the item lands `skipped` directly
//!   (§3.3's `fetching_meta → skipped` — the 判重前移后 main path; no
//!   meta fetch, no media download, FR-LB-07-A1); entry with files
//!   missing → the `redownload_missing` fork (re-download at the same
//!   path, FR-LB-07-A2, or skip); no entry → the unchanged T 2.1 item
//!   pipeline. The M1 registration-time dedup
//!   (`downloading → skipped`) stays as the compatibility edge — the
//!   re-download fork and the single-work journey still land on it.
//! * **执行** — one [`SingleWorkPipeline`] per discovered work, its
//!   ledger preset to that item (the exact shape the T 2.1 retry path
//!   uses), driving the unchanged item pipeline 采集 → 命名 → 下载 →
//!   登记. The run's mode layer (post/like/collect) threads through,
//!   so a likes run's works land under `like/` — and so does their
//!   in-place retry.
//! * **终态** — each item settles through the ledger's gated
//!   transitions; the last item's terminal judgment closes the run
//!   (§3.2's 汇总判定 over all items), with the hub getting one
//!   terminal at the end (per-item phases stream as usual; the J1-style
//!   surface is not the batch journey's progress surface — the task
//!   center (T 2.7) reads the store).
//!
//! Page fetch failures split by ERR-01: retryable ones
//! (Network/RateLimited/SignFailure) wait and retry the *same* cursor —
//! the `throttle::BackoffDirective` wait (the engine's TSK-11 ladder,
//! with the server's `retry_after` hint still outranking it), budget 3
//! (mirroring the item backjump budget; FR-DL-02-A1 退避后全量完成).
//! The engine's TSK-12 circuit stands in front of every attempt: three
//! consecutive backoffs on one platform open it, and an open circuit
//! refuses further fetches — the run blocks run-level with the
//! `rate_limited` presentation (see `throttle`'s module docs for the
//! presentation design; other platforms are never touched). Final
//! failures block the run (§3.2's Run 级阻断: `TargetNotPublic`、登录
//! 失效) — items keep the states they stopped at, mirroring a cancel's
//! freeze.
//!
//! # The incremental cursors (T 2.5, 任务模型 §5 — 增量是默认)
//!
//! Repeat executions only download what is new (FR-LB-07), by caliber:
//!
//! * **`author_posts` (含合集/音乐页变体) — 水位线**: the task's persisted
//!   cursor = max listing `publish_time` over the works its runs
//!   confirmed in the library (created registrations and boundary
//!   skips alike — 已下载作品). The walk stops at the **first strictly
//!   older** work (the caliber is publish-time descending — everything
//!   after it is older); works **at** the watermark (timestamp ties)
//!   and works with no timestamp stay in scope (保守放行: the boundary
//!   work re-checks every run, and a missing timestamp cannot be
//!   judged). The watermark is only the paging bound — **never the
//!   dedup basis**: every in-scope work still runs the fetch-boundary
//!   library check (双保险, 宁可多查不漏).
//! * **likes / collections — 早停**: no cursor value (行为时间 has no
//!   stable watermark). The walk stops after **20 consecutive**
//!   boundary-dedup skips — a fresh work or a pending re-download
//!   resets the streak, so a mixed (混排) listing pages on (断流即续翻);
//!   twenty in a row is the "deep in the old region" signal (不空翻).
//! * **`single_work` — 无游标**: never enters this path; the M1
//!   registration dedup stands (J1 semantics unchanged).
//!
//! **TSK-15 (游标只在 Run 终态时持久化)**: the watermark write is the
//! settle tail's own step, gated on the run's *judgment* having landed
//! (`succeeded`/`partial`/`failed` — 与 Run 成败无关: the domain's
//! watermark is 已下载作品的 max publish_time, so a partial run still
//! advances over its created works; their failed neighbors recover
//! through the in-place item retry, the designed minimal unit). A
//! run-level block, a cancellation, or a crash never reaches the
//! settle tail, so none of them advances the cursor — the unexamined
//! tail stays reachable for the next run (宁可下次多查几页，不可漏作品),
//! and the T 2.4 startup sweep never writes cursors (its guard test).
//! **TSK-16**: 全量任务重跑自动增量 — the cursor is per-task, read by
//! every `run_batch` of that task; no new task, no user action.
//!
//! # The probe (可见性探测, J2-E2)
//!
//! [`WorkEngine::probe_modes`] is the creation-path gate: parse a link,
//! then ask the adapter (via [`PlatformAdapter::probe_visibility`],
//! default = first page) whether each mode it declares is visible.
//! `TargetNotPublic` answers as a per-mode refusal code — the J2 mode
//! tabs grey out with the reason, and a non-public listing never
//! becomes a task. Nothing is persisted on this path.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;

use crate::core::acquisition::error::PipelineError;
use crate::core::acquisition::pipeline::{list_mode_of, SingleWorkPipeline};
use crate::core::acquisition::state::{RunId, WorkEngine, WorkOutcome, WorkStatus};
use crate::core::acquisition::throttle::Access;
use crate::platform::contract::{
    AdapterError, AuthorProfile, ListRequest, PageBatch, PageCursor, ParsedTarget, TargetKind,
    TargetRef,
};
use crate::platform::PlatformAdapter;
use crate::storage::library::{LibraryError, LibraryStore, StoredFile};

use super::task::{ItemState, RunState};

/// How many times one page fetch may fail retryably (ERR-01) before the
/// run blocks — mirrors the item backjump budget
/// (`MAX_ITEM_RETRIES`, 3); FR-DL-02-A1's satisfaction (页级重试, with
/// the TSK-11 ladder landed by T 2.3 riding the same retry point).
const PAGE_RETRY_BUDGET: u32 = 3;

/// A ceiling on pages one listing walk may fetch — the guard against a
/// misbehaving adapter answering the same cursor forever (a contract
/// violation must not hang a run; 10_000 pages is far past any real
/// listing). Crossing it blocks the run run-level with the dedicated
/// `page_limit_exceeded` code (T 2.2's review finding: an adapter
/// contract violation is not a network fault, so it never wears the
/// `network` code).
const MAX_LIST_PAGES: u32 = 10_000;

/// The likes/collections early-stop streak (任务模型 §5, T 2.5's 早停):
/// this many **consecutive** boundary-dedup skips stop the walk. The
/// streak is the cursor semantics for behavior-time calibers — a mixed
/// (混排) listing resets it (断流即续翻), so only a genuine run of
/// already-collected works ends the paging (不空翻).
const EARLY_STOP_STREAK: u32 = 20;

// ---------------------------------------------------------------------------
// The batch execution path
// ---------------------------------------------------------------------------

/// The batch listing journey's executor body (module docs): entered from
/// the single-work pipeline's dispatch when the run's parse yields a
/// list kind, owning its own settle — per-item terminals plus one run
/// judgment plus one hub terminal. The `pipeline` is the run's own
/// (the dispatch consumed it); per-item pipelines are constructed from
/// its collaborators with per-item ledgers.
pub(crate) async fn run_batch(
    pipeline: SingleWorkPipeline,
    run_id: RunId,
    source: &str,
    target: ParsedTarget,
) {
    // The request the adapter pages: the reference comes from the parse
    // (the URL's identity), the kind from the task row (the J2 mode
    // selection — a homepage parses `author_posts` whatever tab the
    // user picked; `create_list_task` persisted the choice).
    let stored_kind = pipeline.ledger.target_kind().await.ok().flatten();
    let request = match &target.reference {
        TargetRef::Listing { variant, list_id } => {
            // A variant (合集/音乐页) is posts semantics by
            // classification — its own kind, whatever a corrupted task
            // row claims.
            ListRequest::variant(TargetKind::AuthorPosts, *variant, list_id.clone())
        }
        TargetRef::Author { author_id } => {
            let kind = stored_kind
                .filter(|kind| kind.is_list_kind())
                .unwrap_or(target.kind);
            ListRequest::author(kind, author_id.clone())
        }
        // The account journey (J3, T 3.4): the listing bound to the
        // logged-in account. The synthetic target arrived from the task
        // row (the dispatch consumed it — no URL parse ever produced
        // it), so its kind is already the stored mode selection.
        TargetRef::Account => ListRequest::account(target.kind),
        TargetRef::Work { .. } => {
            // Unreachable: the dispatch routes list kinds only. Treated
            // as the recognized-but-wrong-shape refusal.
            close_run_level(&pipeline, run_id, "unsupported_link").await;
            return;
        }
    };
    let mode = list_mode_of(request.kind);
    let filters = pipeline.options.listing;
    let platform = target.platform.as_str();
    let Some(adapter) = pipeline.registry.find(platform) else {
        close_run_level(&pipeline, run_id, "unsupported_link").await;
        return;
    };

    tracing::info!(
        run_id,
        source = %source,
        kind = request.kind.code(),
        "batch listing run started"
    );

    // — T 2.5, the caliber's cursor policy (任务模型 §5) —
    // The posts caliber reads its watermark (TSK-15/16: 只拉更新, the
    // walk's lower bound — never the dedup basis); every other caliber
    // answers `None` (早停无游标值 / single works never enter the walk).
    let watermark = read_watermark(&pipeline, run_id, request.kind).await;
    // The early-stop streak is the behavior-time calibers' cursor
    // (likes/collections, the "my" spellings included — Phase 3 will
    // route them here through the login gate without touching this).
    let early_stop = matches!(
        request.kind,
        TargetKind::AuthorLikes
            | TargetKind::AuthorCollections
            | TargetKind::MyLikes
            | TargetKind::MyCollections
    );

    // The walk's accumulators: fresh discoveries (the 数量上限 counts
    // them), the seen set (idempotence bookkeeping for the cap), and
    // the aggregate facts the single hub terminal reports. The
    // `waterline` candidate tracks the listing publish times of this
    // run's **library-confirmed** works — created registrations,
    // boundary skips, and idempotent re-registrations alike (已下载作品
    // 的 max publish_time in the domain's own sense; failed/rejected
    // works never raise it) — the value TSK-15 persists at the
    // terminal.
    let mut discovered: u64 = 0;
    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<StoredFile> = Vec::new();
    let mut any_created = false;
    let mut watermarked_any = false;
    let mut waterline: Option<i64> = None;
    // The consecutive boundary-dedup skips (早停's streak): a fresh or
    // pending-re-download work resets it, a skip verdict grows it.
    let mut streak: u32 = 0;

    let cancelled = || pipeline.cancel.load(Ordering::Relaxed);

    let mut cursor: Option<PageCursor> = None;
    let mut pages: u32 = 0;
    'listing: loop {
        if cancelled() {
            // cancel_run already wrote `running → cancelled` and the
            // hub terminal; the executor only unwinds.
            return;
        }
        pages += 1;
        if pages > MAX_LIST_PAGES {
            tracing::warn!(
                run_id,
                pages,
                "the listing exceeded the page guard — a misbehaving adapter; the run blocks"
            );
            close_run_level(&pipeline, run_id, "page_limit_exceeded").await;
            return;
        }

        // — one page (retryably) — the next fetch happens only after
        //   the previous page's items settled: the walk is
        //   page-at-a-time, so the listing producer can never run
        //   ahead of item execution (逐页消费/背压).
        pipeline
            .hub
            .update(run_id, |run| run.status = WorkStatus::Fetching);
        let batch = match fetch_page(
            &pipeline,
            run_id,
            adapter,
            platform,
            &request,
            cursor.clone(),
        )
        .await
        {
            Ok(batch) => batch,
            Err(PageFetchError::Cancelled) => return,
            Err(PageFetchError::Blocked(code)) => {
                close_run_level(&pipeline, run_id, &code).await;
                return;
            }
        };
        // — the page's works, in listing order (口径 preserved) —
        for meta in batch.items {
            if cancelled() {
                return;
            }
            // T 2.5, the posts watermark (只拉更新): a work *strictly*
            // older stops the walk — the caliber is publish-time
            // descending, so everything after it is older too. Works
            // AT the watermark (ties: the newest collected work, and
            // any work sharing its timestamp) and works with no
            // timestamp stay in scope — 保守放行 (the boundary work
            // re-checks every run; a missing timestamp cannot be
            // judged). The per-item library check still runs for
            // everything in scope (双保险).
            if let Some(bound) = watermark {
                if meta.published_at.is_some_and(|at| at < bound) {
                    tracing::info!(
                        run_id,
                        work_id = %meta.work_id.as_str(),
                        bound,
                        "the work is below the task's watermark; the walk stops (只拉更新)"
                    );
                    break 'listing;
                }
            }
            // 数量上限: the run's in-scope discoveries — new to this
            // walk (a re-served work does not count twice) but
            // **including the boundary skips a re-run produces** (a
            // discovery budget, not a download budget; see the module
            // docs). Once the cap is reached the walk stops (no
            // further items, no further pages).
            if let Some(cap) = filters.max_works {
                if discovered >= u64::from(cap) {
                    break 'listing;
                }
            }
            // 时间范围: an out-of-window work is not this run's scope —
            // it never becomes an item.
            if !filters.accepts_publish_time(meta.published_at) {
                continue;
            }
            let platform = meta.platform.as_str();
            let work_id = meta.work_id.as_str().to_owned();
            let item = match pipeline.ledger.discover_item(platform, &work_id).await {
                Ok(item) => item,
                Err(error) => {
                    // A storage fault mid-discovery: surfaced as the
                    // disk family (the single-work settle's mapping).
                    tracing::warn!(
                        run_id,
                        error = %error,
                        "the discovered item failed to persist; the run blocks"
                    );
                    close_run_level(&pipeline, run_id, "disk_error").await;
                    return;
                }
            };
            if !seen.insert(work_id.clone()) {
                // A re-served work (a retried page repeating it): the
                // standing row is the item and its execution already
                // ran — the re-service is a no-op for the walk (条目
                // 零重复).
                continue;
            }
            discovered += 1;

            // The discovered item enters `fetching_meta` (§3.3's entry
            // edge — the single-work path's `item_started`, the retry
            // path's backjump target): `execute_item` resumes from
            // there.
            let item_ledger = pipeline.ledger.item_ledger(item);
            if let Err(error) = item_ledger.item_started().await {
                tracing::warn!(
                    run_id,
                    error = %error,
                    "the discovered item failed to start; the run blocks"
                );
                close_run_level(&pipeline, run_id, "disk_error").await;
                return;
            }

            // — T 2.5 判重前移 (TSK-14): the fetch-boundary dedup —
            // the library half (entry exists) plus the disk half (its
            // files exist). A hit lands the item `skipped` right here
            // (§3.3's main path: no meta fetch, no media download,
            // FR-LB-07-A1); a miss hands the work to the unchanged
            // item pipeline (fresh works, and missing-file works under
            // `redownload_missing=true` — the same-path re-download
            // whose idempotent re-registration then lands the M1
            // compatibility edge `downloading → skipped`).
            let verdict = dedup_check(&pipeline.library, platform, &work_id).await;
            let boundary_skip = match verdict {
                DedupVerdict::Present => true,
                DedupVerdict::MissingFiles => !pipeline.redownload_missing,
                DedupVerdict::Fresh => false,
            };
            if boundary_skip {
                // The confirmed-in-library work raises the waterline
                // candidate (已下载作品): the value the terminal
                // persists. A boundary skip costs no network at all.
                waterline = waterline.max(meta.published_at);
                if let Err(error) = item_ledger.item_terminal(ItemState::Skipped, None).await {
                    tracing::warn!(
                        run_id,
                        error = %error,
                        "the skipped item's terminal state failed to persist"
                    );
                }
                if early_stop {
                    streak += 1;
                    if streak >= EARLY_STOP_STREAK {
                        tracing::info!(
                            run_id,
                            streak,
                            "consecutive already-collected works reached the early-stop; the walk stops (早停)"
                        );
                        break 'listing;
                    }
                }
                continue;
            }
            // A work the boundary could not settle (fresh, or a pending
            // re-download): the streak resets — the walk is still
            // finding unprocessed works, and a mixed (混排) listing
            // must keep paging (断流即续翻).
            streak = 0;

            // — one item through the unchanged T 2.1 pipeline —
            let item_pipeline = SingleWorkPipeline {
                hub: Arc::clone(&pipeline.hub),
                registry: Arc::clone(&pipeline.registry),
                downloader: Arc::clone(&pipeline.downloader),
                library: Arc::clone(&pipeline.library),
                throttle: Arc::clone(&pipeline.throttle),
                options: pipeline.options.clone(),
                ledger: item_ledger,
                cancel: Arc::clone(&pipeline.cancel),
                mode,
                redownload_missing: pipeline.redownload_missing,
                // T 3.4: the run's session supply threads onto every
                // item's meta fetch (the provide_session contract —
                // an account-bound run's items collect as the login).
                sessions: Arc::clone(&pipeline.sessions),
                account: pipeline.account.clone(),
                session: pipeline.session.clone(),
            };
            let outcome = item_pipeline
                .execute_item(run_id, platform, &meta.work_id)
                .await;
            match outcome {
                Ok((item_files, result)) => {
                    // §3.3's terminal from the registration outcome: a
                    // created entry succeeds; an idempotent repeat or a
                    // conflict leaves the item `skipped`.
                    let state = if result.register == "created" {
                        ItemState::Succeeded
                    } else {
                        ItemState::Skipped
                    };
                    // T 2.5: every successful execution confirms the
                    // work in the library (created, idempotent repeat,
                    // or conflict — the stored entry wins either way),
                    // so its listing publish time feeds the waterline
                    // candidate (已下载作品); a failed or rejected work
                    // never does (its recovery is the retry primitive).
                    waterline = waterline.max(meta.published_at);
                    if let Err(error) = item_pipeline.ledger.item_terminal(state, None).await {
                        tracing::warn!(
                            run_id,
                            error = %error,
                            "the item's terminal state failed to persist"
                        );
                    }
                    files.extend(item_files);
                    any_created |= result.register == "created";
                    watermarked_any |= result.watermarked;
                    // No per-item judgment: the walk owns the run's
                    // terminal (below) — a mid-walk judgment would close
                    // the run while pages remain (§3.2's 汇总判定 fires
                    // over the WHOLE discovered set, at the walk's end).
                }
                Err(PipelineError::Cancelled) => {
                    // cancel_run wrote the run row and the hub terminal;
                    // unwind without item transitions (§3.2).
                    return;
                }
                Err(error) => {
                    // §3.3's 分流: the retryable bucket (ERR-01) lands
                    // `failed`, everything final lands `rejected`.
                    tracing::info!(
                        run_id,
                        work_id = %work_id,
                        code = error.code(),
                        "batch item failed"
                    );
                    let terminal = if error.is_retryable() {
                        ItemState::Failed
                    } else {
                        ItemState::Rejected
                    };
                    // The judgment-free item failure (`item_failed`): a
                    // mid-walk `fail_run` would judge the run over the
                    // discovered-so-far set and close it early — the
                    // walk judges once, at its end.
                    if let Err(ledger_error) = item_pipeline
                        .ledger
                        .item_failed(error.code(), terminal)
                        .await
                    {
                        tracing::warn!(
                            run_id,
                            error = %ledger_error,
                            "the failed item's rows failed to persist"
                        );
                    }
                }
            }
        }

        // — the next page —
        match batch.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
        if let Some(cap) = filters.max_works {
            if discovered >= u64::from(cap) {
                break;
            }
        }
    }

    // The zero-item listing (or a ledger fault on the last judgment)
    // still needs the judgment: an empty listing walks every item (none)
    // and succeeds vacuously.
    let judged = judge_if_ready(&pipeline, run_id).await;
    // TSK-15: the watermark persists *after* the judgment landed a
    // terminal — the one cursor write in the engine (see
    // `persist_watermark`).
    persist_watermark(
        &pipeline,
        run_id,
        request.kind,
        watermark,
        waterline,
        judged,
    )
    .await;
    settle_hub_terminal(
        &pipeline,
        run_id,
        files,
        any_created,
        watermarked_any,
        judged,
    )
    .await;
}

// ---------------------------------------------------------------------------
// T 2.5 — the incremental machinery (watermark / early stop / dedup)
// ---------------------------------------------------------------------------

/// TSK-15/16 (the posts caliber): reads the task's persisted watermark
/// — `None` for every other caliber (早停无游标值; a `single_work` run
/// never enters the walk) and for a task that never reached a
/// cursor-writing terminal (a fresh task, or one whose every run was
/// cut short). A malformed or unreadable stored value answers `None` —
/// the walk goes 全量, never the other way around (宁可多查不漏).
async fn read_watermark(
    pipeline: &SingleWorkPipeline,
    run_id: RunId,
    kind: TargetKind,
) -> Option<i64> {
    if kind != TargetKind::AuthorPosts {
        return None;
    }
    let stored = match pipeline.ledger.cursor_value().await {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(
                run_id,
                error = %error,
                "the task's cursor could not be read; the walk goes full (宁可多查不漏)"
            );
            return None;
        }
    };
    let watermark = stored
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok());
    if watermark.is_none() && stored.is_some() {
        tracing::warn!(
            run_id,
            stored = ?stored,
            "the task's cursor value is malformed; the walk goes full (宁可多查不漏)"
        );
    }
    if let Some(bound) = watermark {
        tracing::info!(
            run_id,
            bound,
            "the walk bounds itself by the task's watermark (只拉更新; the per-item library check still double-guards)"
        );
    }
    watermark
}

/// TSK-14's verdict at the fetch boundary (判重前移): the library half
/// (the `(platform, work_id)` entry exists) plus the disk half (every
/// file the entry lists is present under the library root).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DedupVerdict {
    /// No library entry — the work is new to the library; collect it.
    Fresh,
    /// Entry exists and its files are all on disk — the item skips
    /// (FR-LB-07-A1: no meta fetch, no media download).
    Present,
    /// Entry exists but at least one file is missing — the
    /// `redownload_missing` fork (FR-LB-07-A2).
    MissingFiles,
}

/// The fetch-boundary dedup lookup (TSK-14): SQLite on the blocking
/// pool, the file-existence check on the entry's own recorded paths.
/// A lookup failure answers [`DedupVerdict::Fresh`] — 宁可多查不漏: the
/// item proceeds and registration's own INV-LIB-01 arbitration still
/// guards duplicates (a database broken badly enough to matter here
/// fails the walk's own row inserts first).
async fn dedup_check(library: &Arc<LibraryStore>, platform: &str, work_id: &str) -> DedupVerdict {
    // The lookup AND the file-existence check run together on the
    // blocking pool (AGENTS.md: SQLite and file I/O never run on the
    // async workers — the same rule every other storage touch follows).
    let lookup_library = Arc::clone(library);
    let platform_owned = platform.to_owned();
    let work_id_owned = work_id.to_owned();
    let checked = tokio::task::spawn_blocking(move || -> Result<DedupVerdict, LibraryError> {
        let entry = lookup_library.lookup(&platform_owned, &work_id_owned)?;
        let verdict = match entry {
            None => DedupVerdict::Fresh,
            Some(entry) => {
                let root = lookup_library.library_root();
                let files_present = entry
                    .files
                    .iter()
                    .all(|file| root.join(&file.path).is_file());
                if files_present {
                    DedupVerdict::Present
                } else {
                    DedupVerdict::MissingFiles
                }
            }
        };
        Ok(verdict)
    })
    .await;
    match checked {
        Ok(Ok(verdict)) => verdict,
        error => {
            tracing::warn!(
                platform,
                work_id,
                error = ?error,
                "the dedup lookup failed; the work proceeds as fresh (registration still guards INV-LIB-01)"
            );
            DedupVerdict::Fresh
        }
    }
}

/// TSK-15: the watermark's terminal persistence — the **only** cursor
/// write in the engine, and only when all of these hold:
///
/// * the caliber is `author_posts` (its 合集/音乐页 variants included —
///   they are posts semantics by classification; likes/collections
///   carry no cursor value, 早停无游标值);
/// * the run's **judgment** landed a terminal — `succeeded`/`partial`/
///   `failed`, the walk having completed under its own power (natural
///   end, the watermark bound, the early stop, or the 数量上限). 与 Run
///   成败无关 is the domain's own ruling: a partial/failed judgment
///   still advances over its library-confirmed works (their failed
///   neighbors recover through the in-place item retry, the designed
///   minimal unit — a re-run is the incremental verb, not the retry
///   verb). A run-level block (the walk cut short by the rate-limit
///   budget, login expiry, or the page guard), a cancellation, and a
///   crash **never reach this site by construction** — they return
///   before the settle tail, so the cursor stays exactly where it was
///   and the unexamined tail stays reachable next run (TSK-15: 宁可
///   下次多查几页，不可漏作品). The T 2.4 startup sweep writes no cursors
///   either (its guard test);
/// * the candidate advances: max(previous, this run's library-confirmed
///   publish times) strictly above the previous watermark — the domain's
///   literal 水位线 = 已下载作品的 max publish_time. The confirmed set is
///   every work the walk verified in the library (boundary skips,
///   created registrations, idempotent re-registrations); failed and
///   rejected works never confirm (their states are unresolved, so the
///   watermark deliberately passes under them). Safe by construction:
///   the caliber's descending order means everything strictly above
///   the candidate was examined this run.
async fn persist_watermark(
    pipeline: &SingleWorkPipeline,
    run_id: RunId,
    kind: TargetKind,
    previous: Option<i64>,
    candidate: Option<i64>,
    judged: Option<RunState>,
) {
    if kind != TargetKind::AuthorPosts {
        return;
    }
    let Some(new) = candidate else {
        return;
    };
    let judged_terminal = matches!(
        judged,
        Some(RunState::Succeeded) | Some(RunState::Partial) | Some(RunState::Failed)
    );
    if !judged_terminal {
        // Not judged (the run cancelled, or the judgment failed to
        // persist): TSK-15's gate — no terminal, no write.
        return;
    }
    // The first watermark (previous `None`) always writes; later runs
    // only rewrite on a strictly higher candidate (已下载作品的 max
    // publish_time never regresses). `map_or` spelling: the declared
    // MSRV (1.77.2) predates `Option::is_none_or`.
    let advances = previous.map_or(true, |old| new > old);
    if !advances {
        return;
    }
    tracing::info!(
        run_id,
        previous = ?previous,
        new,
        "the task's watermark advances at the run's terminal (TSK-15)"
    );
    if let Err(error) = pipeline.ledger.write_cursor(&new.to_string()).await {
        tracing::warn!(
            run_id,
            error = %error,
            "the watermark failed to persist; the next walk re-covers the window (宁可多查不漏)"
        );
    }
}

/// Why a page fetch gave up: the user cancelled mid-retry, or the run
/// blocks with the final error's code.
enum PageFetchError {
    /// The cancellation flag fired during a retry wait.
    Cancelled,
    /// The final failure's stable code (ERR-02, the budget exhausted,
    /// or the TSK-12 circuit's `rate_limited` refusal).
    Blocked(String),
}

/// Fetches one page through the backoff-retry loop (T 2.3): the first
/// attempt plus up to [`PAGE_RETRY_BUDGET`] retries of the *same*
/// cursor on retryable failures. `platform` is the request's platform
/// key (the parse's `target.platform` — `ListRequest` itself is
/// adapter-scoped and carries none).
///
/// Every attempt consults the engine's platform circuit first (TSK-12):
/// an open circuit refuses the fetch outright — the run blocks with the
/// `rate_limited` presentation code and the platform is never contacted
/// (暂停该平台所有拉取; other platforms never consult the tripped entry).
/// A retryable failure records one 退避 on the platform's entry — the
/// TSK-11 ladder answers the wait (the server's `retry_after` hint
/// still outranks it, T 2.2's rule kept verbatim) — and three
/// consecutive ones open the circuit. **Every allowed fetch records
/// exactly one outcome** (the single-flight probe's contract): a
/// successful fetch resets the ladder and closes (an open circuit past
/// its cooldown is a half-open probe: its success closes it); the
/// final failure — a terminal error or an exhausted budget — records
/// too: the terminal answer closes (the platform reached us, 不是风控)
/// and the budget's last retryable failure counts its 退避.
///
/// While a backoff is waited out, the hub publishes a
/// `backing_off{platform, remaining_secs}` snapshot — the J2-E payload
/// (平台限流，自动退避中…预计 mm:ss) the task center renders from; the
/// run row stays `running` throughout (a backoff is a wait, not a
/// state — see `throttle`'s module docs for the presentation design).
async fn fetch_page(
    pipeline: &SingleWorkPipeline,
    run_id: RunId,
    adapter: &dyn PlatformAdapter,
    platform: &str,
    request: &ListRequest,
    cursor: Option<PageCursor>,
) -> Result<PageBatch, PageFetchError> {
    let mut attempts: u32 = 0;
    loop {
        // TSK-12: the circuit stands in front of every attempt — an
        // open platform is refused without a network round-trip.
        if pipeline.throttle.check(platform) == Access::Refused {
            tracing::warn!(
                run_id,
                platform,
                "the platform's circuit is open; the listing fetch refuses fast (TSK-12)"
            );
            return Err(PageFetchError::Blocked("rate_limited".to_owned()));
        }
        // T 3.4 (provide_session contract): the run's session rides
        // every page fetch — the account-bound listing walks as the
        // login; the public calibers pass `None` unchanged.
        match adapter
            .list_page(request, cursor.clone(), pipeline.session.as_ref())
            .await
        {
            Ok(batch) => {
                pipeline.throttle.record_success(platform);
                return Ok(batch);
            }
            Err(error) if error.is_retryable() && attempts < PAGE_RETRY_BUDGET => {
                attempts += 1;
                let hint = match &error {
                    AdapterError::RateLimited { retry_after, .. } => *retry_after,
                    _ => None,
                };
                let directive = pipeline.throttle.record_failure(platform, hint);
                if directive.opened {
                    tracing::warn!(
                        run_id,
                        platform,
                        "the platform's circuit opened (TSK-12: three consecutive backoffs; \
                         the cooldown is the platform's scheduler-bound or default window)"
                    );
                }
                // J2-E: the run's progress face carries the remaining
                // wait so the task row can render "预计 mm:ss".
                pipeline.hub.update(run_id, |run| {
                    run.status = WorkStatus::BackingOff {
                        platform: platform.to_owned(),
                        remaining_secs: directive.wait.as_secs(),
                    };
                });
                tracing::info!(
                    run_id,
                    platform,
                    code = error.code(),
                    attempt = attempts,
                    wait = ?directive.wait,
                    "listing page failed; backing off (TSK-11 ladder, hint honored)"
                );
                tokio::time::sleep(directive.wait).await;
                if pipeline.cancel.load(Ordering::Relaxed) {
                    return Err(PageFetchError::Cancelled);
                }
            }
            Err(error) => {
                // T 3.6 交叉审查 (MAJOR-1): the final failure records its
                // outcome too — the half-open probe's single-flight
                // bookkeeping must close whatever the answer was, or a
                // terminal first answer wedges the slot (and the
                // platform) until process restart. The reading, by
                // bucket:
                //
                // * **terminal error** (login expiry, not-public, a
                //   dead target — the ERR-02 bucket): the platform
                //   REACHED us and answered definitively; that is not
                //   a risk-control signal, so the circuit closes and
                //   the ladder resets (record_success). The run still
                //   blocks run-level with the terminal code — the
                //   answer's own handling is unchanged.
                // * **exhausted budget** (retryable, but the page's
                //   retry budget is spent): the failure is a real
                //   退避 like the ones before it — recording it keeps
                //   the consecutive accounting honest (three
                //   consecutive backoffs still open the circuit, even
                //   when the third one exhausted a run's own budget:
                //   防风控优先于完成率).
                if error.is_retryable() {
                    let hint = match &error {
                        AdapterError::RateLimited { retry_after, .. } => *retry_after,
                        _ => None,
                    };
                    let directive = pipeline.throttle.record_failure(platform, hint);
                    if directive.opened {
                        tracing::warn!(
                            run_id,
                            platform,
                            "the platform's circuit opened on the page budget's final backoff \
                             (TSK-12: consecutive accounting includes the unretried last failure)"
                        );
                    }
                } else {
                    pipeline.throttle.record_success(platform);
                }
                return Err(PageFetchError::Blocked(error.code().to_owned()));
            }
        }
    }
}

/// Runs the terminal judgment if the run is ready (the ledger's own
/// gate); warnings only — a judgment fault leaves the row `running` for
/// the final settle to force. Returns the terminal the judgment landed
/// (`None` when the run was not ready, was cancelled, or the judgment
/// failed to persist) — the return value is TSK-15's gate: the
/// watermark only ever persists behind a landed judgment.
async fn judge_if_ready(pipeline: &SingleWorkPipeline, run_id: RunId) -> Option<RunState> {
    match pipeline.ledger.finish_run_if_ready().await {
        Ok(terminal) => {
            if let Some(terminal) = terminal {
                tracing::info!(run_id, ?terminal, "batch listing run judged terminal");
            }
            terminal
        }
        Err(error) => {
            tracing::warn!(
                run_id,
                error = %error,
                "the run's terminal judgment failed to persist"
            );
            None
        }
    }
}

/// The run-level block (§3.2 `failed`: Run 级阻断): the ledger forces the
/// run `failed` with the code, the hub gets its terminal, and the
/// executor returns (items keep the states they stopped at).
async fn close_run_level(pipeline: &SingleWorkPipeline, run_id: RunId, code: &str) {
    tracing::warn!(run_id, code, "batch listing run blocked run-level");
    if let Err(error) = pipeline.ledger.fail_run_level(code).await {
        tracing::warn!(
            run_id,
            error = %error,
            "the run-level block failed to persist"
        );
    }
    pipeline.hub.fail(run_id, code.to_owned());
}

/// The one hub terminal of a judged batch run (module docs: per-item
/// phases streamed all along; the terminal lands once):
/// `succeeded` → `done{files}` with the accumulated registered files;
/// `partial`/`failed` → `failed{code}` with the run row's own failure
/// code (the J1-style row renders the readable reason; the task center
/// (T 2.7) is the batch journey's real surface); `cancelled` already
/// has its terminal; a row stuck `running` (a judgment that could not
/// persist) is forced closed as the disk family.
///
/// T 2.5's review finding (the retry race): the settle tail now holds
/// the watermark write between the judgment and this terminal, so the
/// run row can legitimately **move on** under the settle — a retried
/// item reopens the just-judged run (`partial/failed → running`) while
/// the walk's executor is still settling. The **landed judgment**
/// (`judged: Some(_)`) is therefore the authority for the terminal:
/// the legacy row re-read could observe the reopen as "stuck running"
/// and force a spurious `disk_error` over a run a retry is already
/// re-driving. `judged: None` (the run cancelled, or the judgment
/// itself failed to persist) keeps the legacy behavior — re-read the
/// row, and force the block if it never reached a terminal, so the
/// surface never hangs.
async fn settle_hub_terminal(
    pipeline: &SingleWorkPipeline,
    run_id: RunId,
    files: Vec<StoredFile>,
    any_created: bool,
    watermarked_any: bool,
    judged: Option<RunState>,
) {
    let terminal = match judged {
        Some(terminal @ (RunState::Succeeded | RunState::Partial | RunState::Failed)) => {
            // The judgment landed — report it. The failure code (partial
            // and failed judgments record the first negative item's
            // reason in the row) is a best-effort re-read: a concurrent
            // retry reopen may already have cleared it, in which case
            // the surface falls back to the network family until the
            // retry's own judgment rewrites it — a cosmetic gap on a
            // live-progress cache, never a store fact.
            if terminal == RunState::Succeeded {
                let outcome = WorkOutcome {
                    register: if any_created { "created" } else { "skipped" },
                    actual_quality: None,
                    watermarked: watermarked_any,
                };
                pipeline.hub.finish(run_id, files, outcome);
                return;
            }
            let code = pipeline
                .ledger
                .run_row()
                .await
                .ok()
                .and_then(|run| run.failure_code)
                .unwrap_or_else(|| "network".to_owned());
            pipeline.hub.fail(run_id, code);
            return;
        }
        // Not judged: the run cancelled (its terminal is already
        // written by the cancel path), or the judgment could not
        // persist — the legacy read-and-force below decides.
        None => match pipeline.ledger.run_row().await {
            Ok(run) => run,
            Err(error) => {
                tracing::warn!(
                    run_id,
                    error = %error,
                    "the judged run row could not be read; the hub terminal falls back"
                );
                pipeline.hub.fail(run_id, "disk_error".to_owned());
                return;
            }
        },
        // A judgment never yields these states; unreachable by
        // construction (finish_run_if_ready only judges into the three
        // terminals above).
        Some(other) => {
            tracing::warn!(
                run_id,
                ?other,
                "the judgment returned a non-terminal state; forcing the block"
            );
            let _ = pipeline.ledger.fail_run_level("disk_error").await;
            pipeline.hub.fail(run_id, "disk_error".to_owned());
            return;
        }
    };
    match terminal.state {
        RunState::Succeeded => {
            let outcome = WorkOutcome {
                register: if any_created { "created" } else { "skipped" },
                actual_quality: None,
                watermarked: watermarked_any,
            };
            pipeline.hub.finish(run_id, files, outcome);
        }
        RunState::Partial | RunState::Failed => {
            let code = terminal
                .failure_code
                .unwrap_or_else(|| "network".to_owned());
            pipeline.hub.fail(run_id, code);
        }
        RunState::Cancelled => {
            // cancel_run already wrote the hub terminal.
        }
        RunState::Queued | RunState::Running | RunState::Finishing => {
            // The judgment could not land (its persistence warned on the
            // way); force the block so the surface never hangs.
            tracing::warn!(run_id, ?terminal.state, "the batch run never judged; forcing the block");
            let _ = pipeline.ledger.fail_run_level("disk_error").await;
            pipeline.hub.fail(run_id, "disk_error".to_owned());
        }
    }
}

// ---------------------------------------------------------------------------
// The J2-E2 probe (可见性探测)
// ---------------------------------------------------------------------------

/// One mode's probe answer: `None` — the listing is collectable now;
/// `Some(code)` — the refusal's stable `errors.<code>` (chiefly
/// `target_not_public`, J2-E2 置灰原因).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModeProbe {
    /// The probed listing's stable code — a target kind's code
    /// (`author_posts` / `author_likes` / `author_collections`) for an
    /// author link's modes, or the variant's code (`collection` /
    /// `music_page`) for a variant link's single listing.
    pub kind: String,
    /// The refusal's stable error code, when the mode is not
    /// collectable; `None` when it is.
    pub refusal: Option<String>,
}

/// The J2-E2 probe answer for one pasted link: the platform, the
/// identity the link named, and the per-mode visibility the mode tabs
/// grey against (capability-trimmed — a mode the platform does not
/// declare never appears; the UI never shows its tab).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListingProbe {
    /// The claiming platform's id.
    pub platform: String,
    /// The listing identity the link named: the author id (an author
    /// homepage) or the variant page's id (合集/音乐页).
    pub reference_id: String,
    /// The author's profile (T 2.6, J2 step 1's 作者信息卡) —
    /// best-effort: `None` when the adapter did not answer one (the
    /// card falls back to the reference id), and always `None` for
    /// variant links (a 合集/音乐页 names a listing page, not an
    /// author). Never persisted — the probe path stays 零落库.
    pub author: Option<AuthorProfile>,
    /// One probe per author mode the platform declares (or the single
    /// variant listing), in the J2 tab order 作品/点赞/收藏夹.
    pub modes: Vec<ModeProbe>,
}

impl WorkEngine {
    /// Probes one pasted link's listing visibility (T 2.2, J2-E2): parse,
    /// then ask the adapter per declared mode. The creation path (T 2.6)
    /// calls this *before* creating the task — a non-public mode greys
    /// its tab with the reason and never becomes a task (不产生注定失败
    /// 的任务); nothing is persisted on this path.
    ///
    /// A `single_work` link is refused with the
    /// recognized-but-batch-scope error (the J1 preview is the single
    /// work's own surface); an author link probes the three J2 modes the
    /// platform's capabilities declare; a variant (合集/音乐页) link
    /// probes its one posts-semantics listing.
    pub async fn probe_modes(&self, url: &str) -> Result<ListingProbe, PipelineError> {
        let target = self.registry.parse_url(url).await?;
        let Some(adapter) = self.registry.get(target.platform) else {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        };
        match &target.reference {
            TargetRef::Author { author_id } => {
                // The J2 tab order (作品/点赞/收藏夹), trimmed by the
                // platform's declared capabilities.
                let capabilities = adapter.capabilities();
                // T 2.7 (挂账 5, 探测首页复用): the posts first page is
                // fetched ONCE and serves double duty — the posts tab's
                // visibility answer (the default probe's own semantics:
                // a listing that answers a page is visible) and the
                // author card's profile derivation (the default
                // `fetch_author_profile`'s own source). The old path
                // fetched the same page twice, once through
                // `probe_one` and once through the profile fetch.
                let posts_page = if capabilities.supports(TargetKind::AuthorPosts) {
                    let request = ListRequest::author(TargetKind::AuthorPosts, author_id.clone());
                    Some(adapter.list_page(&request, None, None).await)
                } else {
                    None
                };
                let author = match &posts_page {
                    Some(Ok(batch)) => batch.items.first().map(|first| AuthorProfile {
                        author_id: first.author.author_id.clone(),
                        nickname: first.author.nickname.clone(),
                        avatar_url: first.author.avatar_url.clone(),
                        bio: first.author.bio.clone(),
                    }),
                    // The posts page refused (or the platform declares
                    // no posts): the profile falls back to the trait's
                    // own best-effort fetch, exactly the pre-reuse
                    // stance — a profile failure never fails the probe.
                    _ => adapter.fetch_author_profile(author_id, None).await.ok(),
                };
                let mut modes = Vec::new();
                for kind in [
                    TargetKind::AuthorPosts,
                    TargetKind::AuthorLikes,
                    TargetKind::AuthorCollections,
                ] {
                    if !capabilities.supports(kind) {
                        continue;
                    }
                    // The posts tab answers from the already-fetched
                    // page; the behavior tabs probe their own first
                    // pages.
                    let refusal = if kind == TargetKind::AuthorPosts {
                        posts_page.as_ref().and_then(|result| {
                            result.as_ref().err().map(|error| error.code().to_owned())
                        })
                    } else {
                        let request = ListRequest::author(kind, author_id.clone());
                        probe_one(adapter, &request).await
                    };
                    modes.push(ModeProbe {
                        kind: kind.code().to_owned(),
                        refusal,
                    });
                }
                Ok(ListingProbe {
                    platform: target.platform.to_string(),
                    reference_id: author_id.as_str().to_owned(),
                    author,
                    modes,
                })
            }
            TargetRef::Listing { variant, list_id } => {
                let request =
                    ListRequest::variant(TargetKind::AuthorPosts, *variant, list_id.clone());
                let refusal = probe_one(adapter, &request).await;
                Ok(ListingProbe {
                    platform: target.platform.to_string(),
                    reference_id: list_id.as_str().to_owned(),
                    // A variant link names a listing page (合集/音乐页),
                    // not an author — no profile to collect.
                    author: None,
                    modes: vec![ModeProbe {
                        kind: variant.code().to_owned(),
                        refusal,
                    }],
                })
            }
            TargetRef::Work { .. } => Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            }),
            // The account kinds never reach the URL probe (no URL
            // derives them — the J3 creation gate is the session
            // check, not a visibility probe).
            TargetRef::Account => Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            }),
        }
    }
}

/// One adapter probe's refusal code, `None` when the listing is
/// collectable (the public listing path probes without a session —
/// `author_*` kinds never require one on platforms that declare them).
async fn probe_one(adapter: &dyn PlatformAdapter, request: &ListRequest) -> Option<String> {
    adapter
        .probe_visibility(request, None)
        .await
        .err()
        .map(|error| error.code().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::acquisition::ListingFilters;
    use crate::storage::naming::ListMode;

    /// The listing filters' window judgment (FR-DL-02 时间范围): an
    /// in-window timestamp passes, out-of-window sides refuse, and a
    /// missing timestamp passes (the range cannot judge it — 宁可多查
    /// 不漏; T 2.5's cursors own the precise caliber).
    #[test]
    fn listing_filters_window_judgment() {
        let filters = ListingFilters {
            max_works: None,
            since: Some(100),
            until: Some(200),
        };
        assert!(filters.accepts_publish_time(Some(150)));
        assert!(filters.accepts_publish_time(Some(100)));
        assert!(filters.accepts_publish_time(Some(200)));
        assert!(!filters.accepts_publish_time(Some(99)));
        assert!(!filters.accepts_publish_time(Some(201)));
        assert!(filters.accepts_publish_time(None));
        // Half-open windows judge their own side only.
        let since_only = ListingFilters {
            max_works: None,
            since: Some(100),
            until: None,
        };
        assert!(since_only.accepts_publish_time(Some(i64::MAX)));
        assert!(!since_only.accepts_publish_time(Some(50)));
        let until_only = ListingFilters {
            max_works: None,
            since: None,
            until: Some(200),
        };
        assert!(until_only.accepts_publish_time(Some(0)));
        assert!(!until_only.accepts_publish_time(Some(201)));
    }

    /// The kind → mode-layer mapping: posts (and single works, the
    /// fallbacks) land `post`, likes `like`, collections `collect` —
    /// the UL #20 ListMode spelling the naming layer and registration
    /// use.
    #[test]
    fn list_mode_of_table() {
        assert_eq!(list_mode_of(TargetKind::SingleWork), ListMode::Post);
        assert_eq!(list_mode_of(TargetKind::AuthorPosts), ListMode::Post);
        assert_eq!(list_mode_of(TargetKind::AuthorLikes), ListMode::Like);
        assert_eq!(
            list_mode_of(TargetKind::AuthorCollections),
            ListMode::Collect
        );
    }
}
