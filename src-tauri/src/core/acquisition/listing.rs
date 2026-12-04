//! The batch listing pipeline (T 2.2, FR-DL-02/03/04): the batch Run's
//! execution path and the J2-E2 visibility probe — the acquisition
//! context's second growth step over the single-work pipeline.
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
//!   the 数量上限 caps fresh discoveries (and stops fetching further
//!   pages once reached — the lazy, page-at-a-time walk), the 时间范围
//!   keeps works whose `published_at` falls inside the window. A work
//!   outside the window never becomes an item (it is not this run's
//!   scope); T 2.5's incremental cursors own the precise per-caliber
//!   filter semantics.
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
use crate::core::acquisition::throttle::{Access, BREAKER_COOLDOWN};
use crate::platform::contract::{
    AdapterError, AuthorProfile, ListRequest, PageBatch, PageCursor, ParsedTarget, TargetKind,
    TargetRef,
};
use crate::platform::PlatformAdapter;
use crate::storage::library::StoredFile;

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

    // The walk's accumulators: fresh discoveries (the 数量上限 counts
    // them), the seen set (idempotence bookkeeping for the cap), and
    // the aggregate facts the single hub terminal reports.
    let mut discovered: u64 = 0;
    let mut seen: HashSet<String> = HashSet::new();
    let mut files: Vec<StoredFile> = Vec::new();
    let mut any_created = false;
    let mut watermarked_any = false;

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
            // 数量上限: fresh in-scope discoveries only; once the cap is
            // reached the walk stops (no further items, no further
            // pages).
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
    judge_if_ready(&pipeline, run_id).await;
    settle_hub_terminal(&pipeline, run_id, files, any_created, watermarked_any).await;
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
/// consecutive ones open the circuit. A successful fetch resets the
/// platform's ladder and closes its circuit (an open circuit past its
/// cooldown is a half-open probe: its success closes it).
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
        match adapter.list_page(request, cursor.clone(), None).await {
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
                        cooldown = ?BREAKER_COOLDOWN,
                        "the platform's circuit opened (TSK-12: three consecutive backoffs)"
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
            Err(error) => return Err(PageFetchError::Blocked(error.code().to_owned())),
        }
    }
}

/// Runs the terminal judgment if the run is ready (the ledger's own
/// gate); warnings only — a judgment fault leaves the row `running` for
/// the final settle to force.
async fn judge_if_ready(pipeline: &SingleWorkPipeline, run_id: RunId) {
    if let Err(error) = pipeline.ledger.finish_run_if_ready().await {
        tracing::warn!(
            run_id,
            error = %error,
            "the run's terminal judgment failed to persist"
        );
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
async fn settle_hub_terminal(
    pipeline: &SingleWorkPipeline,
    run_id: RunId,
    files: Vec<StoredFile>,
    any_created: bool,
    watermarked_any: bool,
) {
    let run = match pipeline.ledger.run_row().await {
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
    };
    match run.state {
        RunState::Succeeded => {
            let outcome = WorkOutcome {
                register: if any_created { "created" } else { "skipped" },
                actual_quality: None,
                watermarked: watermarked_any,
            };
            pipeline.hub.finish(run_id, files, outcome);
        }
        RunState::Partial | RunState::Failed => {
            let code = run.failure_code.unwrap_or_else(|| "network".to_owned());
            pipeline.hub.fail(run_id, code);
        }
        RunState::Cancelled => {
            // cancel_run already wrote the hub terminal.
        }
        RunState::Queued | RunState::Running | RunState::Finishing => {
            // The judgment could not land (its persistence warned on the
            // way); force the block so the surface never hangs.
            tracing::warn!(run_id, ?run.state, "the batch run never judged; forcing the block");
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
                let mut modes = Vec::new();
                for kind in [
                    TargetKind::AuthorPosts,
                    TargetKind::AuthorLikes,
                    TargetKind::AuthorCollections,
                ] {
                    if !capabilities.supports(kind) {
                        continue;
                    }
                    let request = ListRequest::author(kind, author_id.clone());
                    let refusal = probe_one(adapter, &request).await;
                    modes.push(ModeProbe {
                        kind: kind.code().to_owned(),
                        refusal,
                    });
                }
                // The author info card's data (T 2.6): best-effort — a
                // profile failure never fails the probe (the modes are
                // the answer; the card falls back to the reference id).
                let author = adapter.fetch_author_profile(author_id, None).await.ok();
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
