//! Streaming downloader (T 1.5): reqwest streaming to disk in 256KB
//! chunks, ordered-candidate failover, and the `.part` + atomic-rename
//! lifecycle.
//!
//! # Position and scope
//!
//! This is the "文件管理器流式下载（256KB chunk）" step of the
//! architecture data flow. It covers INV-LIB-05 up to and including the
//! atomic rename:
//!
//! ```text
//! write `<target>.part` (same directory) → size verification →
//! atomic same-directory rename → [T 1.7: registration + Manifest]
//! ```
//!
//! Registration and the Manifest append belong to T 1.7 and are
//! deliberately absent here.
//!
//! # Candidates and the `.part` policy
//!
//! `DownloadRequest::candidates` is an ordered list of alternates of
//! **one byte-identical resource** — typically PCDN mirrors of the same
//! media URL. The `.part` file accumulates a valid byte *prefix* of
//! that resource across candidates *and across download calls*:
//!
//! * Every attempt opens the next candidate with
//!   `Range: bytes=<part_len>-`, fetching the remaining suffix from
//!   the new node. Switching candidates mid-download therefore keeps
//!   every byte already in the `.part` — the Range semantics carry
//!   the resume across node switches, not just across calls. A retry
//!   entry for the layer above is simply *calling `download` again*:
//!   the existing `.part` is detected and the request resumes.
//! * A node answering the Range request with plain `200` (Range
//!   ignored) gets its full stream from byte 0: the `.part` is
//!   truncated and rewritten. The same applies when a node's
//!   advertised total proves the `.part` longer than the resource (a
//!   stale `.part` from a different resource) — it is reset to zero
//!   and refetched.
//! * A node answering `206` but resuming at a different offset than
//!   requested (or without a usable `Content-Range`) is rejected as
//!   confused (`RangeMismatch`): accepting it would corrupt the
//!   prefix.
//! * A `416` whose `Content-Range: bytes */total` matches the `.part`
//!   length proves the `.part` already complete — the download
//!   finalizes without transferring a byte (idempotent completion of
//!   a transfer interrupted at the very end), *provided* the caller's
//!   `expected_size` agrees: it outranks node headers, so a `.part`
//!   longer than it is reset and refetched (stale), and a shorter one
//!   fails terminally (`SizeMismatch`) — the same verdicts the `206`
//!   path hands the same disagreements.
//! * A node that overruns its advertised total is not trusted: what
//!   it appended is rolled back to the pre-attempt length and the
//!   next candidate continues from there.
//!
//! Byte identity across candidates is the caller's guarantee (the
//! pipeline's media alternates are the same media); this layer
//! verifies what HTTP exposes — offsets and totals — and T 1.7 adds
//! checksum validation above it.
//!
//! # Timeouts and the throughput floor
//!
//! | Control | Default | Mechanism |
//! |---------|---------|-----------|
//! | connect timeout | 15s | `reqwest` `connect_timeout` |
//! | read-gap timeout | 60s | watchdog around every body chunk |
//! | headers timeout | ≤ connect + read-gap | watchdog around `send()` |
//! | throughput floor | 20KB/s over a 10s sliding window | per-candidate monitor |
//!
//! The read-gap watchdog bounds the time between consecutive body
//! chunks (a stalled-but-open stream). A pure trickle is *not* a
//! timeout: that is the floor's job — sustained below-floor rates
//! abandon the candidate for the next one (see [`floor`] for the
//! false-kill protections). Per-candidate failures switch to the next
//! candidate; exhaustion is terminal and keeps the `.part` in place so
//! a later retry resumes where the bytes stopped. Every return path
//! settles the `.part` first — a `tokio::fs::File` write resolves at
//! blocking-pool hand-off, not when the syscall lands (LED-004) — so
//! the prefix a retry's `Range` resumes from is final on disk the
//! moment the call returns.
//!
//! # Progress (FB-01)
//!
//! Byte counts update on every network chunk; events reaching the
//! caller's bounded channel are merged to ≥100ms spacing (see
//! [`progress`]). All file I/O is `tokio::fs`/`reqwest` async —
//! nothing here may run on the renderer thread.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use tokio::fs::OpenOptions;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::storage::download::floor::ThroughputFloor;
use crate::storage::download::progress::ProgressThrottle;
use crate::storage::download::writer::ChunkedWriter;

mod error;
mod floor;
mod progress;
mod writer;

pub use error::CandidateFailure;
pub use error::CandidateFailureKind;
pub use error::DownloadError;
pub use error::IoStage;
pub use progress::ProgressEvent;
pub use writer::DiskWriteStats;

/// Tuning knobs of the downloader. Production defaults implement the
/// phase spec (15s connect / 60s read gap / 20KB/s floor); tests inject
/// tighter values through the same struct, which is also why every
/// budget here is an explicit field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloaderConfig {
    /// TCP/TLS connection establishment timeout (reqwest
    /// `connect_timeout`). Spec: 15s.
    pub connect_timeout: Duration,
    /// Maximum gap between two consecutive body chunks (watchdog
    /// around every chunk read). Spec: 60s.
    pub read_gap_timeout: Duration,
    /// Throughput floor in bytes per second, judged over a full
    /// `floor_window`. Spec: 20KB/s (PCDN slow-node abandon).
    pub throughput_floor: u64,
    /// Sliding window the floor is judged over. Default 10s — long
    /// enough that a transient congestion dip cannot dominate it.
    pub floor_window: Duration,
    /// Maximum size of a single write to the `.part` file. Spec:
    /// 256KB (the architecture data flow's chunk size).
    pub chunk_size: usize,
    /// Minimum spacing between progress events (FB-01). Default 100ms.
    pub progress_min_interval: Duration,
}

impl Default for DownloaderConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            read_gap_timeout: Duration::from_secs(60),
            throughput_floor: 20 * 1024,
            floor_window: Duration::from_secs(10),
            chunk_size: 256 * 1024,
            progress_min_interval: Duration::from_millis(100),
        }
    }
}

/// One download: ordered candidate URLs of one byte-identical
/// resource, the destination file, and the caller's authority about
/// its size.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// Alternates in priority order. Tried in order until one
    /// completes; every failure switches to the next (see the module
    /// docs for the `.part` policy across switches).
    pub candidates: Vec<String>,
    /// Destination file path. The bytes land in `<target>.part` first
    /// and are atomically renamed into place on completion.
    pub target: PathBuf,
    /// The resource's size as declared by the acquisition layer
    /// (metadata API / `WorkMeta`). When present it outranks node
    /// headers — a stream disagreeing with it fails the download with
    /// [`DownloadError::SizeMismatch`] rather than shipping a
    /// mis-sized file.
    pub expected_size: Option<u64>,
}

/// What a completed download reports back to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadOutcome {
    /// Final size of the file now sitting at the target path.
    pub total_bytes: u64,
    /// Bytes already present in the `.part` when this call started
    /// (the resume point; 0 for fresh downloads).
    pub resumed_from: u64,
    /// Index into [`DownloadRequest::candidates`] that completed the
    /// transfer.
    pub candidate_index: usize,
    /// What this call wrote to disk, at write granularity — the
    /// "≤256KB chunks" evidence for the architecture data flow.
    pub disk_writes: DiskWriteStats,
}

/// Downloads one file at a time over a shared, pooled HTTP client.
///
/// The client is expensive (connection pool) — the T 1.8 pipeline
/// holds one `StreamingDownloader` for the app's lifetime.
pub struct StreamingDownloader {
    /// Pooled reqwest client (connect timeout baked in).
    client: reqwest::Client,
    /// Everything else the downloader tunes by.
    config: DownloaderConfig,
}

impl StreamingDownloader {
    /// Creates a downloader with a default client: system proxy
    /// honored, redirects followed, the config's connect timeout.
    pub fn new(config: DownloaderConfig) -> Result<Self, DownloadError> {
        // The tree compiles reqwest `rustls-no-provider` (updater's
        // pin): building any client panics until a process-default
        // crypto provider exists. tauri-plugin-updater installs this
        // exact provider before its own client
        // (updater.rs:492) — mirror it so the downloader's client
        // never depends on plugin initialization order.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // Only fails when another thread raced us to install a
            // provider — either way, one is installed now.
            // rustls 0.23.48 deprecates the ring constructor for missing
            // post-quantum support; ring stays the deliberate choice over
            // cmake-pulling aws-lc-rs (rationale at the rustls pin, Cargo.toml).
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let client = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout)
            .build()
            .map_err(|source| DownloadError::InvalidConfig {
                reason: format!("HTTP client construction failed: {source}"),
            })?;
        Ok(Self::with_client(client, config))
    }

    /// Creates a downloader around a caller-built client. Production
    /// uses [`Self::new`]; the offline test suite builds loopback-only
    /// clients with `no_proxy()` so machine proxy settings can never
    /// reroute 127.0.0.1 traffic.
    pub fn with_client(client: reqwest::Client, config: DownloaderConfig) -> Self {
        Self { client, config }
    }

    /// Streams `request` into `<target>.part` and, on completion,
    /// atomically renames it onto the target path.
    ///
    /// * `progress` receives FB-01-throttled cumulative byte counts.
    ///   A bounded channel is recommended: the downloader never blocks
    ///   on it — an overflowing event is dropped and the next one
    ///   catches the consumer up (events are cumulative snapshots).
    /// * Retrying an interrupted download is re-invoking this method:
    ///   an existing `.part` resumes via `Range` (module docs).
    pub async fn download(
        &self,
        request: DownloadRequest,
        progress: Option<mpsc::Sender<ProgressEvent>>,
    ) -> Result<DownloadOutcome, DownloadError> {
        validate(&self.config)?;
        if request.candidates.is_empty() {
            return Err(DownloadError::NoCandidates);
        }

        let part_path = part_path(&request.target);
        if let Some(parent) = request.target.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(io_error(IoStage::CreateDir))?;
            }
        }

        // The resume point: whatever a previous call (or a previous
        // candidate on this call) managed to leave in the .part.
        let initial_len = match tokio::fs::metadata(&part_path).await {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
            Err(source) => {
                return Err(DownloadError::Io {
                    stage: IoStage::InspectPart,
                    source,
                })
            }
        };

        let mut throttle = progress.map(|sink| {
            ProgressThrottle::new(
                self.config.progress_min_interval,
                sink,
                initial_len,
                request.expected_size,
            )
        });
        if let Some(throttle) = throttle.as_mut() {
            throttle.emit_initial(Instant::now());
        }

        let mut part = PartState::new(part_path, self.config.chunk_size, initial_len);
        let mut attempts: Vec<CandidateFailure> = Vec::new();

        for (index, url) in request.candidates.iter().enumerate() {
            let before_len = part.len();
            match self
                .try_candidate(url, &request, &mut part, throttle.as_mut())
                .await
            {
                AttemptOutcome::Completed => {
                    // Onward to T 1.7's registration; the caller only
                    // ever sees a finished file, never a .part.
                    return Ok(DownloadOutcome {
                        total_bytes: part.len(),
                        resumed_from: initial_len,
                        candidate_index: index,
                        disk_writes: part.stats(),
                    });
                }
                AttemptOutcome::Failed(kind) => {
                    attempts.push(CandidateFailure {
                        index,
                        label: candidate_label(url),
                        kind,
                        bytes_appended: part.len().saturating_sub(before_len),
                    });
                }
                AttemptOutcome::Terminal(err) => return Err(err),
            }
        }

        // Every candidate failed. The .part stays on disk — the retry
        // entry this layer owes the pipeline above (module docs).
        Err(DownloadError::AllCandidatesFailed { attempts })
    }

    /// Runs one candidate end to end: request → headers verdict →
    /// body streaming → verification → sync → atomic rename. Network-
    /// shaped failures come back as [`AttemptOutcome::Failed`] (the
    /// outer loop switches candidates); local I/O and
    /// caller-authority size failures are
    /// [`AttemptOutcome::Terminal`].
    async fn try_candidate(
        &self,
        url: &str,
        request: &DownloadRequest,
        part: &mut PartState,
        mut throttle: Option<&mut ProgressThrottle>,
    ) -> AttemptOutcome {
        let config = &self.config;

        // Send the request, resuming from whatever the .part holds.
        // Only a non-empty prefix gets a Range header — bytes=0- is
        // both redundant and mishandled by some CDNs.
        let mut http = self.client.get(url);
        if part.len() > 0 {
            http = http.header(reqwest::header::RANGE, format!("bytes={}-", part.len()));
        }
        // Headers watchdog: connect (≤15s) plus first-response budget
        // (≤60s) — a node accepting TCP then never answering must not
        // hold the slot forever.
        let headers_budget = config.connect_timeout + config.read_gap_timeout;
        let mut response = match tokio::time::timeout(headers_budget, http.send()).await {
            Err(_) => {
                return AttemptOutcome::Failed(CandidateFailureKind::HeadersTimeout {
                    budget: headers_budget,
                })
            }
            Ok(Err(err)) => {
                return AttemptOutcome::Failed(CandidateFailureKind::Connect {
                    detail: leaf_detail(&err),
                })
            }
            Ok(Ok(response)) => response,
        };

        // Verdict on what this node says about the resource, before
        // any body byte is trusted. `resolved_total` is the size this
        // download is complete at: the caller's word when present,
        // otherwise the node's.
        let expected = request.expected_size;
        let resolved_total: Option<u64>;
        match response.status().as_u16() {
            206 => {
                // A 206 answers our Range request. It must resume
                // exactly where the .part ends — anything else would
                // corrupt the prefix.
                match parse_content_range(response.headers()) {
                    Some(ContentRange::Range { start, total }) => {
                        if start != part.len() {
                            return AttemptOutcome::Failed(CandidateFailureKind::RangeMismatch {
                                requested: part.len(),
                                served: Some(start),
                            });
                        }
                        resolved_total = expected.or(total);
                        if let Some(total) = resolved_total {
                            if part.len() > total {
                                let part_len = part.len();
                                if let Err(err) = truncate(part, 0).await {
                                    return AttemptOutcome::Terminal(err);
                                }
                                return AttemptOutcome::Failed(
                                    CandidateFailureKind::PartExceedsTotal { part_len, total },
                                );
                            }
                        }
                    }
                    // A 206 without a usable Content-Range is a
                    // confused node, not a resumable state.
                    _ => {
                        return AttemptOutcome::Failed(CandidateFailureKind::RangeMismatch {
                            requested: part.len(),
                            served: None,
                        })
                    }
                }
            }
            200 => {
                // A 200 to a Range request means the node ignored it
                // and is sending the whole resource: accept, but only
                // by discarding the .part prefix it would collide
                // with.
                if part.len() > 0 {
                    if let Err(err) = truncate(part, 0).await {
                        return AttemptOutcome::Terminal(err);
                    }
                }
                resolved_total = expected.or_else(|| content_length(response.headers()));
            }
            416 => {
                // "Range not satisfiable": the .part already covers
                // the node's whole resource. A 416 is only sent when
                // the requested start is past the end, so a matching
                // total proves the .part complete — but only after the
                // caller's expected_size has had its say: it outranks
                // node headers (DownloadRequest contract), so a node
                // total that disagrees with it is resolved exactly the
                // way the 206 path resolves the same disagreements —
                // PartExceedsTotal (stale .part, reset and switch) or
                // terminal SizeMismatch (short of the authoritative
                // size with the stream already exhausted).
                match parse_content_range(response.headers()) {
                    Some(ContentRange::Unsatisfiable { total }) if total == part.len() => {
                        match expected {
                            // The .part (== node total) is longer than
                            // the caller-authoritative size: a stale
                            // .part — reset it and let the next
                            // candidate refetch, mirroring the 206
                            // path's PartExceedsTotal handling.
                            Some(expected) if total > expected => {
                                let part_len = total;
                                if let Err(err) = truncate(part, 0).await {
                                    return AttemptOutcome::Terminal(err);
                                }
                                return AttemptOutcome::Failed(
                                    CandidateFailureKind::PartExceedsTotal {
                                        part_len,
                                        total: expected,
                                    },
                                );
                            }
                            // The node is out of bytes but the caller
                            // says the resource is bigger — the
                            // download can never be completed at this
                            // size, mirroring the 206 path's
                            // clean-EOF-vs-expected handling.
                            Some(expected) if total < expected => {
                                return AttemptOutcome::Terminal(DownloadError::SizeMismatch {
                                    expected,
                                    actual: total,
                                });
                            }
                            // expected agrees (or never spoke): the
                            // node's matching total proves completion —
                            // finalize without a byte transferred.
                            _ => {
                                if let Some(throttle) = throttle.as_deref_mut() {
                                    throttle.set_total(Some(total));
                                }
                                if let Err(err) = finalize(part, &request.target, throttle).await {
                                    return AttemptOutcome::Terminal(err);
                                }
                                return AttemptOutcome::Completed;
                            }
                        }
                    }
                    Some(ContentRange::Unsatisfiable { total }) if part.len() > total => {
                        let part_len = part.len();
                        if let Err(err) = truncate(part, 0).await {
                            return AttemptOutcome::Terminal(err);
                        }
                        return AttemptOutcome::Failed(CandidateFailureKind::PartExceedsTotal {
                            part_len,
                            total,
                        });
                    }
                    // No usable Content-Range, or a total that agrees
                    // the .part is short: this node cannot serve us.
                    _ => {
                        return AttemptOutcome::Failed(CandidateFailureKind::Status { code: 416 });
                    }
                }
            }
            code => {
                return AttemptOutcome::Failed(CandidateFailureKind::Status { code });
            }
        }

        // Stream the body chunk by chunk under the read-gap
        // watchdog, judging the throughput floor on arrival.
        if let Some(throttle) = throttle.as_deref_mut() {
            throttle.set_total(resolved_total);
        }
        let attempt_base = part.len();
        let mut floor = ThroughputFloor::new(config.floor_window, config.throughput_floor);
        let mut received: u64 = 0;
        loop {
            let chunk = match tokio::time::timeout(config.read_gap_timeout, response.chunk()).await
            {
                Err(_) => {
                    return failed_with_flush(
                        part,
                        CandidateFailureKind::ReadGapTimeout {
                            budget: config.read_gap_timeout,
                        },
                    )
                    .await
                }
                Ok(Err(err)) => {
                    return failed_with_flush(
                        part,
                        CandidateFailureKind::Stream {
                            detail: leaf_detail(&err),
                        },
                    )
                    .await
                }
                Ok(Ok(None)) => break, // clean end of stream
                Ok(Ok(Some(bytes))) => bytes,
            };

            let now = Instant::now();
            floor.on_bytes(now, chunk.len() as u64);
            if let Some(verdict) = floor.tripped() {
                // Below the floor for a full window: abandon this node
                // for the next candidate. The tripping chunk is
                // discarded — a node this slow will not finish the
                // suffix in any reasonable time.
                return failed_with_flush(
                    part,
                    CandidateFailureKind::ThroughputFloor {
                        floor_bps: verdict.floor_bps,
                        observed_bps: verdict.observed_bps,
                        window: verdict.window,
                    },
                )
                .await;
            }

            received += chunk.len() as u64;
            if let Some(throttle) = throttle.as_deref_mut() {
                throttle.on_bytes(now, chunk.len() as u64);
            }
            if let Err(source) = part.write(&chunk).await {
                return AttemptOutcome::Terminal(DownloadError::Io {
                    stage: IoStage::WritePart,
                    source,
                });
            }

            // Overflow: a node sending past the size this download is
            // complete at. Against the caller's authoritative size that
            // is terminal; against a node's own claim the node is
            // untrustworthy — roll its bytes back and switch.
            if let Some(total) = resolved_total {
                let absolute = attempt_base + received;
                if absolute > total {
                    if Some(total) == expected {
                        return terminal_settled(
                            part,
                            DownloadError::SizeMismatch {
                                expected: total,
                                actual: absolute,
                            },
                        )
                        .await;
                    }
                    if let Err(err) = truncate(part, attempt_base).await {
                        return AttemptOutcome::Terminal(err);
                    }
                    return failed_with_flush(
                        part,
                        CandidateFailureKind::Overflow {
                            received: absolute,
                            advertised_total: total,
                        },
                    )
                    .await;
                }
            }
        }

        // Clean end of stream: drain the buffered tail, then verify
        // the completed size before anything is renamed into place.
        // (Completion is settled below where outcomes diverge: the
        // failure returns settle via the flush barrier, the success
        // path via `sync_and_close`'s `sync_all`.)
        if let Err(source) = part.drain_tail().await {
            return AttemptOutcome::Terminal(DownloadError::Io {
                stage: IoStage::WritePart,
                source,
            });
        }
        let final_len = part.len();
        if let Some(total) = resolved_total {
            if final_len != total {
                if Some(total) == expected {
                    // The resource itself disagrees with the caller —
                    // no candidate can change its size.
                    return terminal_settled(
                        part,
                        DownloadError::SizeMismatch {
                            expected: total,
                            actual: final_len,
                        },
                    )
                    .await;
                }
                // The node's stream ended short of its own advertised
                // total: keep the received prefix and let the next
                // candidate fetch the rest via Range.
                return failed_with_flush(
                    part,
                    CandidateFailureKind::Truncated {
                        received: final_len,
                        advertised_total: total,
                    },
                )
                .await;
            }
        }

        // INV-LIB-05 up to the rename: flush + sync, then the
        // same-directory atomic rename.
        if let Err(err) = finalize(part, &request.target, throttle).await {
            return AttemptOutcome::Terminal(err);
        }
        AttemptOutcome::Completed
    }
}

/// The result of one candidate attempt from the download loop's view.
enum AttemptOutcome {
    /// The file is complete on disk: synced and renamed into place.
    Completed,
    /// This candidate failed; try the next one.
    Failed(CandidateFailureKind),
    /// The whole call fails (local I/O or caller-authority size).
    Terminal(DownloadError),
}

/// Settles the failed candidate's prefix (drains the buffered tail
/// and waits for it to land, so every received byte is on disk for
/// the next candidate's `Range` resume), then reports the failure. A
/// flush that itself fails is the more actionable terminal error.
async fn failed_with_flush(part: &mut PartState, kind: CandidateFailureKind) -> AttemptOutcome {
    if let Err(source) = part.flush_tail().await {
        return AttemptOutcome::Terminal(DownloadError::Io {
            stage: IoStage::WritePart,
            source,
        });
    }
    AttemptOutcome::Failed(kind)
}

/// Settles the `.part` before a terminal error propagates: the file
/// stays on disk for a later retry, and its prefix must be final when
/// the caller observes the failure — the same guarantee
/// [`failed_with_flush`] gives switchable failures (LED-004). A
/// flush that itself fails is the more actionable terminal error.
async fn terminal_settled(part: &mut PartState, err: DownloadError) -> AttemptOutcome {
    match part.flush_tail().await {
        Ok(()) => AttemptOutcome::Terminal(err),
        Err(source) => AttemptOutcome::Terminal(DownloadError::Io {
            stage: IoStage::WritePart,
            source,
        }),
    }
}

/// Completes a finished transfer: sync, atomic rename, and the final
/// FB-01 event. Returns the terminal I/O error, if any.
async fn finalize(
    part: &mut PartState,
    target: &Path,
    throttle: Option<&mut ProgressThrottle>,
) -> Result<(), DownloadError> {
    if let Err(source) = part.sync_and_close().await {
        return Err(DownloadError::Io {
            stage: IoStage::SyncPart,
            source,
        });
    }
    tokio::fs::rename(part.path(), target)
        .await
        .map_err(io_error(IoStage::Rename))?;
    if let Some(throttle) = throttle {
        throttle.emit_final(Instant::now());
    }
    Ok(())
}

/// Maps an I/O error onto the terminal download error for `stage`.
fn io_error(stage: IoStage) -> impl FnOnce(std::io::Error) -> DownloadError {
    move |source| DownloadError::Io { stage, source }
}

/// Rejects configurations a caller could only have assembled wrong —
/// zero budgets would fire the watchdog instantly and a zero chunk
/// size cannot chunk anything.
fn validate(config: &DownloaderConfig) -> Result<(), DownloadError> {
    let reason = if config.chunk_size == 0 {
        "chunk size must be > 0"
    } else if config.floor_window.is_zero() {
        "floor window must be > 0"
    } else if config.progress_min_interval.is_zero() {
        "progress min interval must be > 0"
    } else if config.connect_timeout.is_zero() {
        "connect timeout must be > 0"
    } else if config.read_gap_timeout.is_zero() {
        "read gap timeout must be > 0"
    } else {
        return Ok(());
    };
    Err(DownloadError::InvalidConfig {
        reason: reason.to_owned(),
    })
}

/// `<target>.part` — same directory, literal suffix (INV-LIB-05). Not
/// `with_extension`, which would *replace* an extension (`a.mp4` →
/// `a.part`).
fn part_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

/// The log-safe label for a candidate URL: everything up to the query
/// string, plus a marker that one existed. PCDN URLs sign access in
/// query parameters — the label keeps those out of error text and
/// logs by construction (the redact filter is the sink-side backstop).
fn candidate_label(url: &str) -> String {
    match url.split_once('?') {
        Some((prefix, _)) => format!("{prefix}?..."),
        None => url.to_owned(),
    }
}

/// The deepest error in a chain, Display'd — reqwest's own messages
/// embed the full (signed) URL; its leaf causes (hyper/io) do not, so
/// the leaf is what error details are built from. Truncated so a
/// pathological message cannot flood a log line.
fn leaf_detail(err: &(dyn std::error::Error + 'static)) -> String {
    let mut leaf = err;
    while let Some(next) = leaf.source() {
        leaf = next;
    }
    let detail = leaf.to_string();
    if detail.is_empty() {
        "network error".to_owned()
    } else if detail.chars().count() > 200 {
        // Char-counted, not byte-sliced: a byte slice at 200 can land
        // mid-codepoint (Windows network errors are localized CJK) and
        // panic; losing fractions of a character to the cap is fine.
        format!("{}…", detail.chars().take(200).collect::<String>())
    } else {
        detail
    }
}

/// A parsed `Content-Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentRange {
    /// `bytes start-…[/total]` — the total may be unknown (`*`).
    Range { start: u64, total: Option<u64> },
    /// `bytes */total` — the 416 form.
    Unsatisfiable { total: u64 },
}

/// Parses a `Content-Range` header value. Strict on purpose: a
/// mis-parsed offset silently corrupts the resume.
fn parse_content_range(headers: &reqwest::header::HeaderMap) -> Option<ContentRange> {
    let value = headers
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .trim();
    let rest = value.strip_prefix("bytes ")?.trim();
    if let Some(total) = rest.strip_prefix("*/") {
        return Some(ContentRange::Unsatisfiable {
            total: total.trim().parse().ok()?,
        });
    }
    let (range, total) = match rest.split_once('/') {
        Some((range, "*")) => (range, None),
        Some((range, total)) => {
            let total: u64 = total.trim().parse().ok()?;
            (range, Some(total))
        }
        None => return None,
    };
    // Only the start offset matters here — the downloader always
    // requests open-ended ranges, so `end` is never inspected.
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    Some(ContentRange::Range { start, total })
}

/// The node-declared size from `Content-Length`, if present.
fn content_length(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The `.part` file's durable state across candidates: one open
/// chunked writer, the durable prefix length, and write stats merged
/// across any truncate/reopen cycles.
struct PartState {
    /// Path of the `.part` file.
    path: PathBuf,
    /// Maximum write size (the config's chunk size).
    chunk_size: usize,
    /// Durable prefix length on disk — flushed bytes only; the
    /// writer's buffered tail is deliberately excluded so it matches
    /// what a later Range resume would actually see. A drained write
    /// may briefly still be in flight (a tokio `File` write resolves
    /// at blocking-pool hand-off, not at syscall completion);
    /// [`Self::flush_tail`] is the barrier that makes this length
    /// final on disk before anyone observes it.
    len: u64,
    /// Length of the file when the current writer was opened — the
    /// stats count from zero, so `len = open_base + stats.bytes`.
    open_base: u64,
    /// The open writer, if this call already opened one.
    writer: Option<ChunkedWriter<tokio::fs::File>>,
    /// Write stats from writers closed by truncate/reopen cycles.
    accumulated: DiskWriteStats,
}

impl PartState {
    /// Creates the state for a part file holding `initial_len` bytes.
    fn new(path: PathBuf, chunk_size: usize, initial_len: u64) -> Self {
        Self {
            path,
            chunk_size,
            len: initial_len,
            open_base: initial_len,
            writer: None,
            accumulated: DiskWriteStats::default(),
        }
    }

    /// The `.part` path (for the final rename).
    fn path(&self) -> &Path {
        &self.path
    }

    /// The durable prefix length on disk.
    fn len(&self) -> u64 {
        self.len
    }

    /// Writes network bytes through the chunked writer, opening the
    /// file on first use — append when resuming, truncate-create
    /// otherwise.
    async fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.ensure_open().await?;
        let writer = self.writer.as_mut().expect("ensure_open opened the file");
        writer.write_bytes(data).await?;
        self.len = self.open_base + writer.stats.bytes_written;
        Ok(())
    }

    /// Writes the buffered tail out AND waits for it to land on disk,
    /// so the durable prefix matches everything received by the time
    /// the caller observes the outcome. Called when a candidate fails
    /// (its prefix must survive, settled, for the next candidate)
    /// and before terminal size verdicts.
    ///
    /// The sync is not polish: a `tokio::fs::File` write resolves at
    /// blocking-pool hand-off, not at syscall completion, so a
    /// drained tail alone could still be in flight when the call
    /// returns. Under load that window widens enough for observers
    /// to read a stale prefix — LED-004 caught exactly this: the
    /// `.part` read one full 256KB chunk short (262144 on disk vs
    /// 300000 received) and the retry, probing after the tail
    /// landed, resumed at an offset no observer had seen.
    /// `ChunkedWriter::sync_data` first waits for the in-flight
    /// write; when this returns, the prefix on disk is final.
    async fn flush_tail(&mut self) -> std::io::Result<()> {
        self.drain_tail().await?;
        if let Some(writer) = self.writer.as_mut() {
            writer.sync_data().await?;
        }
        Ok(())
    }

    /// Drains the writer's buffered tail into a queued write and
    /// refreshes the durable-prefix bookkeeping. The write may still
    /// be in flight when this returns — completion is
    /// [`Self::flush_tail`]'s barrier; the success path settles via
    /// [`Self::sync_and_close`]'s `sync_all`.
    async fn drain_tail(&mut self) -> std::io::Result<()> {
        if let Some(writer) = self.writer.as_mut() {
            writer.flush_partial().await?;
            self.len = self.open_base + writer.stats.bytes_written;
        }
        Ok(())
    }

    /// Sets the file to exactly `len` bytes (rollback of a
    /// misbehaving candidate's appended bytes, or a stale-prefix
    /// reset) and continues appends from there.
    async fn truncate_to(&mut self, len: u64) -> std::io::Result<()> {
        // Settle any in-flight write before resizing: closing the
        // writer detaches its handle, and a write still on the pool
        // could land past the new, shorter length — silently undoing
        // the rollback (the same LED-004 hand-off window).
        if let Some(writer) = self.writer.as_mut() {
            writer.sync_data().await?;
        }
        self.close_writer();
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            // No truncate: set_len below sizes the file precisely (and
            // must not race a truncate to zero while shrinking).
            .truncate(false)
            .open(&self.path)
            .await?;
        file.set_len(len).await?;
        drop(file);
        self.len = len;
        self.open_base = len;
        Ok(())
    }

    /// Flushes and `sync_all`s the file so the rename that follows
    /// cannot outlive the data (fsync-before-rename ordering).
    async fn sync_and_close(&mut self) -> std::io::Result<()> {
        if self.writer.is_none() {
            // A zero-byte transfer (or a 416-finalize of a pre-existing
            // complete .part) may never have opened the file — make
            // sure the .part exists so the rename has something to
            // rename. Append-mode when it exists (nothing truncated),
            // empty create when it does not.
            self.ensure_open().await?;
        }
        // Drain only — the `sync_all` below is this path's completion
        // barrier (it waits for the in-flight write first), so no
        // second flush is needed here.
        self.drain_tail().await?;
        if let Some(writer) = self.writer.take() {
            let stats = writer.stats;
            let file = writer.into_inner();
            file.sync_all().await?;
            self.accumulated = merge_stats(self.accumulated, stats);
        }
        Ok(())
    }

    /// What this call wrote, merged across truncate/reopen cycles.
    fn stats(&self) -> DiskWriteStats {
        match &self.writer {
            Some(writer) => merge_stats(self.accumulated, writer.stats),
            None => self.accumulated,
        }
    }

    /// Opens the part file in the mode matching the resume state.
    async fn ensure_open(&mut self) -> std::io::Result<()> {
        if self.writer.is_some() {
            return Ok(());
        }
        let file = if self.len > 0 {
            OpenOptions::new()
                .write(true)
                .create(true)
                .append(true)
                .open(&self.path)
                .await?
        } else {
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&self.path)
                .await?
        };
        self.open_base = self.len;
        self.writer = Some(ChunkedWriter::new(file, self.chunk_size));
        Ok(())
    }

    /// Closes any open writer, merging its stats.
    fn close_writer(&mut self) {
        if let Some(writer) = self.writer.take() {
            self.accumulated = merge_stats(self.accumulated, writer.stats);
        }
    }
}

/// Truncates through [`PartState`] and maps the failure to the
/// terminal download error.
async fn truncate(part: &mut PartState, len: u64) -> Result<(), DownloadError> {
    part.truncate_to(len)
        .await
        .map_err(io_error(IoStage::TruncatePart))
}

/// Merges two write-stat snapshots (truncate/reopen cycles).
fn merge_stats(a: DiskWriteStats, b: DiskWriteStats) -> DiskWriteStats {
    DiskWriteStats {
        write_count: a.write_count + b.write_count,
        max_write_size: a.max_write_size.max(b.max_write_size),
        bytes_written: a.bytes_written + b.bytes_written,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_path_appends_without_replacing_extensions() {
        assert_eq!(
            part_path(Path::new("library/video/clip.mp4")),
            Path::new("library/video/clip.mp4.part")
        );
        assert_eq!(part_path(Path::new("plain")), Path::new("plain.part"));
    }

    #[test]
    fn candidate_label_drops_the_query() {
        assert_eq!(
            candidate_label("https://cdn.example.com/video.mp4?sign=aBcD&e=123"),
            "https://cdn.example.com/video.mp4?..."
        );
        assert_eq!(
            candidate_label("https://cdn.example.com/video.mp4"),
            "https://cdn.example.com/video.mp4"
        );
    }

    #[test]
    fn leaf_detail_reports_the_deepest_cause() {
        #[derive(Debug)]
        struct Outer;
        #[derive(Debug)]
        struct Inner;
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("outer (https://signed.example/x?token=hunter2)")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&Inner)
            }
        }
        impl std::fmt::Display for Inner {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("connection reset")
            }
        }
        impl std::error::Error for Inner {}
        // The leaf, not reqwest-style outer text with the signed URL.
        assert_eq!(leaf_detail(&Outer), "connection reset");
    }

    fn header_map(pairs: &[(&'static str, &str)]) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                reqwest::header::HeaderName::from_static(name),
                reqwest::header::HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn content_range_table() {
        let cases: Vec<(&str, Option<ContentRange>)> = vec![
            (
                "bytes 500-999/1000",
                Some(ContentRange::Range {
                    start: 500,
                    total: Some(1000),
                }),
            ),
            (
                "bytes 500-999/*",
                Some(ContentRange::Range {
                    start: 500,
                    total: None,
                }),
            ),
            (
                "bytes */600",
                Some(ContentRange::Unsatisfiable { total: 600 }),
            ),
            (
                "bytes 0-99/100",
                Some(ContentRange::Range {
                    start: 0,
                    total: Some(100),
                }),
            ),
            // Malformed variants a CDN might emit.
            ("bytes 500", None),
            ("bytes abc-999/1000", None),
            ("octets 500-999/1000", None),
            ("", None),
        ];
        for (value, expected) in cases {
            let headers = header_map(&[("content-range", value)]);
            assert_eq!(parse_content_range(&headers), expected, "value: {value:?}");
        }
    }

    #[test]
    fn content_length_parses() {
        assert_eq!(
            content_length(&header_map(&[("content-length", "4096")])),
            Some(4096)
        );
        assert_eq!(
            content_length(&header_map(&[("content-length", "junk")])),
            None
        );
        assert_eq!(content_length(&header_map(&[])), None);
    }

    #[tokio::test]
    async fn empty_candidates_and_bad_config_fail_fast() {
        // The lib's own provider bootstrap (mirrors `new`), so the
        // bare test client below can be built.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // rustls 0.23.48 deprecates the ring constructor for missing
            // post-quantum support; ring stays the deliberate choice over
            // cmake-pulling aws-lc-rs (rationale at the rustls pin, Cargo.toml).
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let client = reqwest::Client::new();
        let target = std::env::temp_dir().join("lumicatch-t15-rejected.bin");

        // No candidates: rejected before any request or I/O.
        let downloader =
            StreamingDownloader::with_client(client.clone(), DownloaderConfig::default());
        let err = downloader
            .download(
                DownloadRequest {
                    candidates: vec![],
                    target: target.clone(),
                    expected_size: None,
                },
                None,
            )
            .await
            .expect_err("no candidates must fail");
        assert!(matches!(err, DownloadError::NoCandidates));
        assert!(!target.exists());
        assert!(!part_path(&target).exists());

        // Zero chunk size (and every other zero budget): invalid.
        let bad = DownloaderConfig {
            chunk_size: 0,
            ..DownloaderConfig::default()
        };
        let downloader = StreamingDownloader::with_client(client, bad);
        let err = downloader
            .download(
                DownloadRequest {
                    candidates: vec!["http://localhost/ignored".to_owned()],
                    target,
                    expected_size: None,
                },
                None,
            )
            .await
            .expect_err("zero chunk size must fail");
        assert!(matches!(err, DownloadError::InvalidConfig { .. }));
    }

    #[tokio::test]
    async fn part_state_flush_tail_lands_the_prefix_before_returning() {
        // LED-004: a `tokio::fs::File` write resolves at
        // blocking-pool hand-off, not when the syscall lands, so a
        // drained tail can still be in flight. `flush_tail` is the
        // barrier — the path metadata must show every received byte
        // the moment it returns.
        let target = std::env::temp_dir().join(format!(
            "lumicatch-t15-led004-flush-{}.bin",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&target);
        let mut part = PartState::new(target.clone(), 256 * 1024, 0);
        // One full chunk (queued mid-"stream") plus a tail that only
        // the flush drains — the exact shape of the field failure.
        part.write(&[7u8; 262_144]).await.expect("write full chunk");
        part.write(&[7u8; 37_856]).await.expect("buffer the tail");
        part.flush_tail()
            .await
            .expect("flush_tail settles the prefix");
        assert_eq!(
            std::fs::metadata(&target).expect("part exists").len(),
            300_000,
            "the received prefix is on disk when flush_tail returns"
        );
        let _ = std::fs::remove_file(&target);
    }

    #[tokio::test]
    async fn part_state_truncate_settles_inflight_writes_first() {
        // LED-004 rollback class: a full-chunk write can still be in
        // flight when the rollback truncates through a fresh handle;
        // settling first is what keeps set_len's result final.
        let target = std::env::temp_dir().join(format!(
            "lumicatch-t15-led004-truncate-{}.bin",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&target);
        let mut part = PartState::new(target.clone(), 256 * 1024, 0);
        part.write(&[9u8; 262_144]).await.expect("write full chunk");
        part.write(&[9u8; 1]).await.expect("buffer a byte");
        part.truncate_to(0).await.expect("rollback to zero");
        assert_eq!(
            std::fs::metadata(&target).expect("part exists").len(),
            0,
            "the truncation is final when truncate_to returns"
        );
        let _ = std::fs::remove_file(&target);
    }
}
