//! Streaming downloader integration suite (T 1.5).
//!
//! Everything here drives [`StreamingDownloader`] against the
//! hand-rolled loopback mock HTTP server in `tests/common` — no real
//! network, fully repeatable (see the common module docs for why the
//! mock is hand-rolled and how hermeticity is enforced).
//!
//! Evidence map (scenario → test):
//!
//! | Scenario | Test |
//! |----------|------|
//! | interrupted retry resumes via `Range` | `interrupted_download_resumes_with_range` |
//! | slow node abandoned within floor; all-slow terminal | `slow_node_abandoned_within_floor_switches_candidate`, `all_candidates_slow_fails_terminally` |
//! | 256KB chunked writes | `writes_land_in_256kb_chunks` |
//! | connect / read-gap / headers timeout paths | `read_gap_timeout_switches_candidate`, `headers_hang_times_out_and_switches`, `connect_failure_fails_over` |
//! | atomic rename + pre-rename verification | `atomic_rename_leaves_no_part`, `expected_size_mismatch_is_terminal`, `early_ending_stream_resumes_via_next_candidate` |
//! | FB-01 progress merging + exact counts | `progress_events_merge_to_100ms`, `progress_counts_are_exact_table_driven` |
//! | node-confusion verdicts (review round 1) | `completed_part_416_honors_expected_size`, `confused_resume_offset_is_rejected`, `bare_206_without_content_range_is_rejected`, `stale_part_longer_than_expected_is_reset_via_206`, `part_longer_than_416_total_is_reset`, `overrunning_node_is_rolled_back_and_switched` |

mod common;

use std::time::Duration;

use common::{body, fixture, Behavior, MockRoute, TempTarget};
use lumicatch_lib::storage::file_manager::{
    CandidateFailureKind, DownloadError, DownloadRequest, ProgressEvent, StreamingDownloader,
};

/// A downloader with the default test budgets: 300ms connect / 300ms
/// read-gap / 1s floor window over the spec's 20KB/s floor and 256KB
/// chunk.
fn downloader() -> StreamingDownloader {
    common::test_downloader(300, 300, |_| {})
}

/// The `.part` file's current length, 0 if absent.
fn part_len(target: &TempTarget) -> u64 {
    std::fs::metadata(target.part())
        .map(|m| m.len())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Scenario 1 — interrupted retry resumes via Range
// ---------------------------------------------------------------------------

#[tokio::test]
async fn interrupted_download_resumes_with_range() {
    let body = body(600_000);
    // The stream dies 300KB into a 600KB body.
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/video",
            behavior: Behavior::DropAfter {
                body: std::sync::Arc::new(body.clone()),
                after: 300_000,
            },
        }],
        "resume",
    )
    .await;

    // First attempt: the interrupted stream fails the (single) candidate
    // and leaves a .part holding every byte that arrived.
    let first = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/video")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("interrupted stream must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &first else {
        panic!("candidate failure must be terminal only after exhaustion, got: {first:?}");
    };
    assert_eq!(attempts.len(), 1);
    assert!(
        matches!(attempts[0].kind, CandidateFailureKind::Stream { .. }),
        "mid-body connection drop is a stream failure: {:?}",
        attempts[0].kind
    );
    let kept = part_len(&target);
    assert!(kept > 0 && kept <= 300_000, "partial bytes kept: {kept}");
    // LED-004: the failure must not return before every received byte
    // is on disk. A `tokio::fs::File` write resolves at
    // blocking-pool hand-off, not at syscall completion — under load
    // the 37856-byte tail was still in flight here, the `.part` read
    // one full chunk short (262144 vs 300000 received), and the
    // retry, probing after the detached pool task landed the tail,
    // resumed at an offset this test had never observed. The
    // interrupted path now settles its writes before returning, so
    // the on-disk prefix is final at this point, deterministically.
    assert_eq!(
        kept, 300_000,
        "every received byte is on disk the moment the call returns"
    );
    assert!(!target.path.exists(), "no target file after failure");

    // Retry: the same URL, and the request must carry
    // `Range: bytes=<kept>-` — the断点续传 acceptance.
    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/video")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("retry succeeds");
    let requests = server.requests_for("/video");
    assert_eq!(requests.len(), 2, "one request per attempt");
    assert!(
        requests[0].range.is_none(),
        "fresh download sends no Range header: {:?}",
        requests[0].range
    );
    assert_eq!(
        requests[1].range.as_deref(),
        Some(format!("bytes={kept}-").as_str()),
        "retry must resume exactly from the bytes kept on disk"
    );

    // Final file: byte-exact, .part renamed away, outcome truthful.
    assert_eq!(outcome.total_bytes, 600_000);
    assert_eq!(outcome.resumed_from, kept);
    assert_eq!(target.read(), body);
    assert!(!target.part().exists(), "atomic rename consumed the .part");
}

// ---------------------------------------------------------------------------
// Scenario 2 — throughput floor
// ---------------------------------------------------------------------------

#[tokio::test]
async fn slow_node_abandoned_within_floor_switches_candidate() {
    let body = body(300_000);
    // 2KB every 250ms = 8KB/s, sustained — strictly below the 20KB/s
    // floor with the 1s test window. A healthy mirror follows.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/slow",
                behavior: Behavior::Trickle {
                    body: std::sync::Arc::new(body.clone()),
                    burst: 2 * 1024,
                    interval: Duration::from_millis(250),
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "floor-switch",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/slow"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes the download");

    // The slow candidate was abandoned via the floor verdict, not via a
    // timeout — the two are distinct failure kinds.
    let slow_requests = server.requests_for("/slow");
    let healthy_requests = server.requests_for("/healthy");
    assert_eq!(slow_requests.len(), 1, "slow candidate tried once");
    assert!(slow_requests[0].range.is_none(), "fresh download");
    assert_eq!(healthy_requests.len(), 1, "healthy candidate tried once");
    let resumed: u64 = healthy_requests[0]
        .range
        .as_deref()
        .and_then(|range| range.strip_prefix("bytes=")?.split_once('-'))
        .and_then(|(start, _)| start.parse().ok())
        .expect("healthy candidate resumes from the slow prefix");
    assert!(
        resumed > 0 && resumed <= 64 * 1024,
        "slow node fed some bytes the healthy node skipped: {resumed}"
    );

    // …and the file is byte-exact with the candidate that finished it.
    assert_eq!(outcome.candidate_index, 1);
    // The call itself started fresh; the resume happened across
    // candidates inside it (the Range header above).
    assert_eq!(outcome.resumed_from, 0);
    assert_eq!(target.read(), body);
    assert!(!target.part().exists());
}

/// The slow nodes' trickle cadence in [`all_candidates_slow_fails_terminally`]:
/// 2KB every 250ms, i.e. 8KB/s — squarely below the 20KB/s floor.
const SLOW_NODE_INTERVAL: Duration = Duration::from_millis(250);

/// Read-gap budget for [`all_candidates_slow_fails_terminally`]'s downloader
/// (LED-005).
///
/// Every `response.chunk()` wait against a trickle node spans one
/// [`SLOW_NODE_INTERVAL`] (250ms). The suite default read-gap budget
/// (300ms) left a 50ms margin, and that margin has to absorb the trickle
/// server task's *scheduling* delay, not just timer jitter: the mock
/// server runs on the test's own single-threaded runtime, and when the
/// host starves that thread past both timers at once the downloader can
/// be polled first, find no bytes yet and read its delay as elapsed —
/// the trickle write has not happened. The watchdog's `ReadGapTimeout`
/// then reached the `floor verdict per slow candidate` assertion instead
/// of `ThroughputFloor` (1 round in 25 under the LED-004 load loop: a
/// parallel cargo build plus back-to-back relink).
///
/// 1000ms = the floor window and 4× the trickle interval. It guards
/// against timer drift under extreme host load and does **not** change
/// the verdict semantics: the floor still trips on the first arrival at
/// or past the 1s window (~1s per slow candidate, exactly as before)
/// and the assertion below is untouched. The watchdog can now only be
/// reached when the runtime is starved for ≥750ms in one go (an
/// observed read gap of a full second or more); this test has no node
/// that goes silent that long, so under real load the verdict stays a
/// floor verdict — but under extreme starvation that is probabilistic,
/// not impossible. The drift margin grows from 50ms to 750ms.
const SLOW_NODE_READ_GAP_MS: u64 = 1_000;

#[tokio::test]
async fn all_candidates_slow_fails_terminally() {
    let body = body(300_000);
    let trickle = || Behavior::Trickle {
        body: std::sync::Arc::new(body.clone()),
        burst: 2 * 1024,
        interval: SLOW_NODE_INTERVAL,
    };
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/slow-a",
                behavior: trickle(),
            },
            MockRoute {
                path: "/slow-b",
                behavior: trickle(),
            },
        ],
        "floor-terminal",
    )
    .await;

    let err = common::test_downloader(300, SLOW_NODE_READ_GAP_MS, |_| {})
        .download(
            DownloadRequest {
                candidates: vec![server.url("/slow-a"), server.url("/slow-b")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("all candidates slow must fail terminally");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert_eq!(attempts.len(), 2);
    // Both failures are floor verdicts — a kind clearly distinct from
    // timeouts or stream errors.
    for attempt in attempts {
        assert!(
            matches!(
                attempt.kind,
                CandidateFailureKind::ThroughputFloor { floor_bps, .. } if floor_bps == 20 * 1024
            ),
            "floor verdict per slow candidate: {:?}",
            attempt.kind
        );
    }
    // The .part survives for a later retry to resume from.
    assert!(part_len(&target) > 0);
    assert!(!target.path.exists());
}

// ---------------------------------------------------------------------------
// Scenario 3 — 256KB chunked writes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn writes_land_in_256kb_chunks() {
    let body = body(1_000_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/big",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "chunks",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/big")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("download succeeds");

    // 1,000,000 bytes = 3 × 256KB full chunks + one 175,712-byte tail.
    let stats = outcome.disk_writes;
    assert_eq!(stats.write_count, 4, "3 full chunks + the tail");
    assert_eq!(
        stats.max_write_size,
        256 * 1024,
        "no write exceeds the chunk size"
    );
    assert_eq!(stats.bytes_written, 1_000_000);
    assert_eq!(target.read(), body);
}

// ---------------------------------------------------------------------------
// Scenario 4 — timeout paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn read_gap_timeout_switches_candidate() {
    let body = body(200_000);
    // Node 1 answers 200 with a 200KB Content-Length, then the body
    // never arrives; node 2 is healthy.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/stalled",
                behavior: Behavior::StallBody { total: 200_000 },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "read-gap",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/stalled"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), body);

    // …and the failure itself is visible only through the error type —
    // re-download from scratch to observe the kind via exhaustion.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/stalled",
            behavior: Behavior::StallBody { total: 200_000 },
        }],
        "read-gap-only",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/stalled")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("stalled-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert_eq!(attempts.len(), 1);
    assert!(
        matches!(attempts[0].kind, CandidateFailureKind::ReadGapTimeout { budget } if budget == Duration::from_millis(300)),
        "read-gap timeout kind: {:?}",
        attempts[0].kind
    );
}

#[tokio::test]
async fn headers_hang_times_out_and_switches() {
    let body = body(100_000);
    // Node 1 accepts TCP and the request, then never answers; node 2
    // is healthy. The headers watchdog (connect + read-gap budget)
    // must fire within the test's 300ms + 300ms.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/black-hole",
                behavior: Behavior::StallHeaders,
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "headers-hang",
    )
    .await;

    let started = std::time::Instant::now();
    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/black-hole"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), body);
    // Well under the sum of both budgets plus slack — the hang was cut
    // short by the watchdog, not by luck.
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "headers watchdog fired promptly"
    );

    // The kind surfaces via the same exhaustion pattern.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/black-hole",
            behavior: Behavior::StallHeaders,
        }],
        "headers-hang-only",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/black-hole")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("black-hole-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(attempts[0].kind, CandidateFailureKind::HeadersTimeout { budget } if budget == Duration::from_millis(600)),
        "headers timeout kind: {:?}",
        attempts[0].kind
    );
}

#[tokio::test]
async fn connect_failure_fails_over() {
    let body = body(100_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/healthy",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "connect-failover",
    )
    .await;

    // TEST-NET-1 (RFC 5737): reserved, never routed — the connection
    // either times out against the 300ms budget or is refused outright;
    // both are Connect-kind candidate failures. Either way the healthy
    // candidate must take over.
    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![
                    "http://192.0.2.1:9/unreachable".to_owned(),
                    server.url("/healthy"),
                ],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), body);
}

#[tokio::test]
async fn http_error_status_switches_candidate() {
    let body = body(100_000);
    // Node 1 answers 500 on every request; node 2 is healthy. A plain
    // HTTP error is a switchable candidate failure — distinct from
    // timeouts and stream errors.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/broken",
                behavior: Behavior::Status {
                    code: 500,
                    headers: vec![],
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "status-500",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/broken"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), body);

    // The kind surfaces via exhaustion.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/broken",
            behavior: Behavior::Status {
                code: 500,
                headers: vec![],
            },
        }],
        "status-500-only",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/broken")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("broken-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(attempts[0].kind, CandidateFailureKind::Status { code: 500 }),
        "HTTP status kind: {:?}",
        attempts[0].kind
    );
}

// ---------------------------------------------------------------------------
// Scenario 5 — atomic rename + pre-rename verification
// ---------------------------------------------------------------------------

#[tokio::test]
async fn atomic_rename_leaves_no_part() {
    let body = body(400_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/video",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "rename",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/video")],
                target: target.path.clone(),
                expected_size: Some(400_000),
            },
            None,
        )
        .await
        .expect("download succeeds");
    assert_eq!(outcome.total_bytes, 400_000);
    assert!(target.path.exists());
    assert!(!target.part().exists(), "the .part is renamed away");
    assert_eq!(target.read(), body);
}

#[tokio::test]
async fn completed_part_finalizes_via_416_without_transfer() {
    let body = body(600_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/video",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "part-complete",
    )
    .await;
    // Simulate a previous call interrupted at the very last moment: the
    // .part already holds the whole resource.
    std::fs::write(target.part(), &body).expect("seed the .part");

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/video")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("complete .part finalizes");
    // The node answered the past-the-end Range with 416 + a matching
    // total, which proves completion without a body transfer…
    let requests = server.requests_for("/video");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=600000-"));
    // …and nothing was written or re-fetched this call.
    assert_eq!(outcome.total_bytes, 600_000);
    assert_eq!(outcome.resumed_from, 600_000);
    assert_eq!(outcome.disk_writes.write_count, 0);
    assert_eq!(target.read(), body);
    assert!(!target.part().exists());
}

#[tokio::test]
async fn range_ignoring_node_truncates_the_part() {
    let body = body(200_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/always-full",
            behavior: Behavior::IgnoreRange {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "range-ignored",
    )
    .await;
    // A stale .part from something else: the node's 200 (Range ignored)
    // must discard it, not append to it.
    std::fs::write(target.part(), b"stale-garbage-prefix").expect("seed a stale .part");

    downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/always-full")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("download succeeds");
    let requests = server.requests_for("/always-full");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].range.as_deref(),
        Some("bytes=20-"),
        "the stale .part (20 bytes) was probed first"
    );
    // Byte-exact against the body alone — the stale prefix is gone.
    assert_eq!(target.read(), body);
    assert!(!target.part().exists());
}

#[tokio::test]
async fn expected_size_mismatch_is_terminal() {
    let body = body(1_000);
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/short",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "size-mismatch",
    )
    .await;

    // The caller's expected_size outranks the node: a resource that
    // overruns it fails the whole call — no candidate can change the
    // resource's size.
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/short"), server.url("/short")],
                target: target.path.clone(),
                expected_size: Some(500),
            },
            None,
        )
        .await
        .expect_err("expected-size violation must be terminal");
    assert!(
        matches!(err, DownloadError::SizeMismatch { expected: 500, .. }),
        "terminal size mismatch, got: {err:?}"
    );
    assert!(!target.path.exists(), "nothing renamed into place");

    // A short resource against the caller's size is terminal too.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/long",
            behavior: Behavior::TruncatedChunked {
                body: std::sync::Arc::new(body[..500].to_vec()),
                advertise_total: 500,
            },
        }],
        "size-mismatch-short",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/long")],
                target: target2.path.clone(),
                expected_size: Some(1_000),
            },
            None,
        )
        .await
        .expect_err("short resource against expected size must be terminal");
    assert!(
        matches!(
            err,
            DownloadError::SizeMismatch {
                expected: 1_000,
                actual: 500
            }
        ),
        "terminal short mismatch, got: {err:?}"
    );
}

#[tokio::test]
async fn early_ending_stream_resumes_via_next_candidate() {
    let body = body(100_000);
    // Node 1 advertises 100KB (Content-Range) but its chunked stream
    // ends cleanly after 40KB; node 2 serves the whole body and honors
    // Range. The 40KB prefix must survive and the second node must
    // fetch exactly the remaining suffix.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/early-end",
                behavior: Behavior::TruncatedChunked {
                    body: std::sync::Arc::new(body[..40_000].to_vec()),
                    advertise_total: 100_000,
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "early-end",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/early-end"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("second candidate completes the file");
    assert_eq!(outcome.candidate_index, 1);
    // The 40KB prefix arrived within this call, so the call itself
    // started fresh — the cross-candidate resume is proven by the
    // healthy node's Range request below.
    assert_eq!(outcome.resumed_from, 0);
    let requests = server.requests_for("/healthy");
    assert_eq!(requests[0].range.as_deref(), Some("bytes=40000-"));
    assert_eq!(target.read(), body);
}

// ---------------------------------------------------------------------------
// Scenarios 6/7 — FB-01 progress merging + exact counts
// ---------------------------------------------------------------------------

#[tokio::test]
async fn progress_events_merge_to_100ms() {
    let body = body(300_000);
    // 8KB every 15ms: a ~560ms transfer whose 38 network bursts would
    // mean 38+ raw progress events without FB-01 merging.
    let (server, target) = fixture(
        vec![MockRoute {
            path: "/trickle",
            behavior: Behavior::Trickle {
                body: std::sync::Arc::new(body.clone()),
                burst: 8 * 1024,
                interval: Duration::from_millis(15),
            },
        }],
        "progress-merge",
    )
    .await;

    let (tx, mut rx) = tokio::sync::mpsc::channel::<ProgressEvent>(1024);
    let collector = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push((tokio::time::Instant::now(), event));
        }
        events
    });
    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/trickle")],
                target: target.path.clone(),
                expected_size: None,
            },
            Some(tx),
        )
        .await
        .expect("download succeeds");
    let events = collector.await.expect("collector finishes");
    assert_eq!(outcome.total_bytes, 300_000);

    // The final event counts every byte (scenario 7's exactness).
    assert_eq!(
        events.last().map(|(_, event)| event.downloaded),
        Some(300_000),
        "final event reports the total received: {:?}",
        events.last()
    );
    // …but the event count is far below the burst count (FB-01
    // merging): ~6 expected, generous ceiling 12.
    assert!(
        events.len() <= 12,
        "events must be merged, got {} for 38 bursts",
        events.len()
    );
    assert!(
        events.len() >= 4,
        "progress must actually flow: {}",
        events.len()
    );
    // Every adjacent pair except the final flush keeps the ≥100ms
    // spacing (the last event may follow immediately — the completion
    // flush always reaches the consumer).
    for pair in events.windows(2).take(events.len().saturating_sub(2)) {
        let gap = pair[1].0.duration_since(pair[0].0);
        assert!(
            gap >= Duration::from_millis(90),
            "events spaced ≥100ms (10ms collector slack): {gap:?}"
        );
    }
}

#[tokio::test]
async fn progress_counts_are_exact_table_driven() {
    // Every size class — empty file, sub-chunk, exactly one chunk, one
    // byte over, multi-chunk — reports exactly N received bytes, and
    // the file matches byte-exact.
    let sizes: [usize; 6] = [0, 1, 999, 256 * 1024, 256 * 1024 + 1, 700_000];
    for (index, size) in sizes.into_iter().enumerate() {
        let body = body(size);
        let (server, target) = fixture(
            vec![MockRoute {
                path: "/exact",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            }],
            &format!("exact-{index}"),
        )
        .await;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<ProgressEvent>(1024);
        let collector = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        });
        let outcome = downloader()
            .download(
                DownloadRequest {
                    candidates: vec![server.url("/exact")],
                    target: target.path.clone(),
                    expected_size: None,
                },
                Some(tx),
            )
            .await
            .expect("download succeeds");
        let events = collector.await.expect("collector finishes");

        assert_eq!(
            events.last().map(|event| event.downloaded),
            Some(size as u64),
            "size {size}: last progress event counts every byte"
        );
        // The initial event precedes any response, so its total can be
        // unknown; every later event carries the node's exact size.
        assert!(
            events
                .iter()
                .skip(1)
                .all(|event| event.total == Some(size as u64)),
            "size {size}: total is reported on every post-response event: {events:?}"
        );
        assert_eq!(outcome.total_bytes, size as u64);
        assert_eq!(target.read(), body, "size {size}: byte-exact file");
        assert!(!target.part().exists(), "size {size}: no .part remains");
    }
}

// ---------------------------------------------------------------------------
// Node-confusion verdicts (review round 1 gap coverage)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn completed_part_416_honors_expected_size() {
    let full = body(600_000);
    let declared = body(500_000);
    // Direction A: the .part (== the node's 600KB total) is LONGER than
    // the caller-authoritative 500KB — a stale .part. The 416 must not
    // finalize it (INV-LIB-05's verification step and the "expected
    // outranks node headers" contract both say no): reset, switch, and
    // refetch the whole resource from the healthy mirror.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/bigger-node",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(full.clone()),
                },
            },
            MockRoute {
                path: "/mirror",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(declared.clone()),
                },
            },
        ],
        "416-expected-smaller",
    )
    .await;
    std::fs::write(target.part(), &full).expect("seed the complete-looking .part");

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/bigger-node"), server.url("/mirror")],
                target: target.path.clone(),
                expected_size: Some(500_000),
            },
            None,
        )
        .await
        .expect("mirror completes at the authoritative size");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(
        target.read(),
        declared,
        "the caller's size is the truth, not the node's"
    );
    assert!(!target.part().exists());
    // The stale .part was reset: the mirror fetched from byte zero.
    let requests = server.requests_for("/mirror");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].range.is_none());

    // The stale verdict's kind, pinned via exhaustion.
    let (server3, target3) = fixture(
        vec![MockRoute {
            path: "/bigger-node",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(full.clone()),
            },
        }],
        "416-expected-smaller-only",
    )
    .await;
    std::fs::write(target3.part(), &full).expect("seed the complete-looking .part");
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server3.url("/bigger-node")],
                target: target3.path.clone(),
                expected_size: Some(500_000),
            },
            None,
        )
        .await
        .expect_err("stale .part against the authoritative size must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::PartExceedsTotal {
                part_len: 600_000,
                total: 500_000
            }
        ),
        "stale-part verdict: {:?}",
        attempts[0].kind
    );

    // Direction B: the node is out of bytes but the caller says the
    // resource is BIGGER — nothing can complete it at that size.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/small-node",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(full.clone()),
            },
        }],
        "416-expected-bigger",
    )
    .await;
    std::fs::write(target2.part(), &full).expect("seed the complete-looking .part");
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/small-node")],
                target: target2.path.clone(),
                expected_size: Some(700_000),
            },
            None,
        )
        .await
        .expect_err("short of the authoritative size is terminal");
    assert!(
        matches!(
            err,
            DownloadError::SizeMismatch {
                expected: 700_000,
                actual: 600_000
            }
        ),
        "terminal size mismatch, got: {err:?}"
    );
    assert!(!target2.path.exists());
}

#[tokio::test]
async fn confused_resume_offset_is_rejected() {
    let body = body(500_000);
    // A node that answers the Range request with a 206 starting 64
    // bytes past the requested offset: accepting it would corrupt the
    // prefix, so it must be rejected for the next candidate.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/skewed",
                behavior: Behavior::RangeAtOffset {
                    body: std::sync::Arc::new(body.clone()),
                    skew: 64,
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "range-skew",
    )
    .await;
    // A valid 1000-byte prefix from a previous attempt.
    std::fs::write(target.part(), &body[..1000]).expect("seed a valid prefix");

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/skewed"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(outcome.resumed_from, 1000);
    let requests = server.requests_for("/healthy");
    assert_eq!(requests[0].range.as_deref(), Some("bytes=1000-"));
    assert_eq!(target.read(), body);

    // The confused-offset verdict's kind, via exhaustion — and the
    // seeded prefix must stay untouched for the next retry.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/skewed",
            behavior: Behavior::RangeAtOffset {
                body: std::sync::Arc::new(body.clone()),
                skew: 64,
            },
        }],
        "range-skew-only",
    )
    .await;
    std::fs::write(target2.part(), &body[..1000]).expect("seed a valid prefix");
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/skewed")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("skewed-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::RangeMismatch {
                requested: 1000,
                served: Some(1064)
            }
        ),
        "confused-offset verdict: {:?}",
        attempts[0].kind
    );
    assert_eq!(
        part_len(&target2),
        1000,
        "the valid prefix survives the rejection"
    );
}

#[tokio::test]
async fn bare_206_without_content_range_is_rejected() {
    let body = body(100_000);
    // A 206 with no Content-Range at all: the downloader must reject
    // the unknown offset instead of appending it to a fresh download.
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/bare",
                behavior: Behavior::Bare206 {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(body.clone()),
                },
            },
        ],
        "bare-206",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/bare"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), body);

    // The verdict's kind, via exhaustion.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/bare",
            behavior: Behavior::Bare206 {
                body: std::sync::Arc::new(body.clone()),
            },
        }],
        "bare-206-only",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/bare")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("bare-206-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::RangeMismatch {
                requested: 0,
                served: None
            }
        ),
        "bare-206 verdict: {:?}",
        attempts[0].kind
    );
    assert_eq!(part_len(&target2), 0, "nothing from the bare 206 was kept");
}

#[tokio::test]
async fn stale_part_longer_than_expected_is_reset_via_206() {
    // A 1200-byte stale .part against the caller's authoritative
    // 1000-byte resource, served by a node big enough to honor the
    // Range from 1200: the 206 verdict is part > expected → reset and
    // refetch from zero, never an append onto the stale bytes.
    let healthy_body = body(1000);
    let big_node_body = body(1500);
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/big-node",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(big_node_body.clone()),
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(healthy_body.clone()),
                },
            },
        ],
        "stale-206",
    )
    .await;
    std::fs::write(target.part(), vec![7u8; 1200]).expect("seed a stale .part");

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/big-node"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: Some(1000),
            },
            None,
        )
        .await
        .expect("healthy candidate completes at the authoritative size");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(
        target.read(),
        healthy_body,
        "the stale bytes are gone, not appended to"
    );
    let requests = server.requests_for("/healthy");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].range.is_none(),
        "refetched from zero after the reset"
    );

    // The verdict's kind, via exhaustion.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/big-node",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(big_node_body.clone()),
            },
        }],
        "stale-206-only",
    )
    .await;
    std::fs::write(target2.part(), vec![7u8; 1200]).expect("seed a stale .part");
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/big-node")],
                target: target2.path.clone(),
                expected_size: Some(1000),
            },
            None,
        )
        .await
        .expect_err("big-node-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::PartExceedsTotal {
                part_len: 1200,
                total: 1000
            }
        ),
        "206 stale-part verdict: {:?}",
        attempts[0].kind
    );
}

#[tokio::test]
async fn part_longer_than_416_total_is_reset() {
    // A 700-byte stale .part against a 500-byte node: the 416's
    // Content-Range total reveals the staleness.
    let healthy = body(500);
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/small-node",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(healthy.clone()),
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(healthy.clone()),
                },
            },
        ],
        "part-over-416",
    )
    .await;
    std::fs::write(target.part(), vec![9u8; 700]).expect("seed a stale .part");

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/small-node"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    assert_eq!(target.read(), healthy);
    // The stale .part was probed past the node's end, then reset.
    let probes = server.requests_for("/small-node");
    assert_eq!(probes[0].range.as_deref(), Some("bytes=700-"));
    let requests = server.requests_for("/healthy");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].range.is_none());

    // The verdict's kind, via exhaustion.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/small-node",
            behavior: Behavior::Serve {
                body: std::sync::Arc::new(healthy.clone()),
            },
        }],
        "part-over-416-only",
    )
    .await;
    std::fs::write(target2.part(), vec![9u8; 700]).expect("seed a stale .part");
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/small-node")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("small-node-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::PartExceedsTotal {
                part_len: 700,
                total: 500
            }
        ),
        "416 stale-part verdict: {:?}",
        attempts[0].kind
    );
}

#[tokio::test]
async fn overrunning_node_is_rolled_back_and_switched() {
    // A node advertising 500 bytes but streaming 800: nothing it sent
    // is trusted — its bytes are rolled back to the pre-attempt length
    // and the healthy mirror fetches the whole resource from zero.
    let healthy = body(500);
    let overrun = body(800);
    let (server, target) = fixture(
        vec![
            MockRoute {
                path: "/overrun",
                behavior: Behavior::OverrunChunked {
                    body: std::sync::Arc::new(overrun.clone()),
                    advertise_total: 500,
                },
            },
            MockRoute {
                path: "/healthy",
                behavior: Behavior::Serve {
                    body: std::sync::Arc::new(healthy.clone()),
                },
            },
        ],
        "overrun",
    )
    .await;

    let outcome = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server.url("/overrun"), server.url("/healthy")],
                target: target.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect("healthy candidate completes");
    assert_eq!(outcome.candidate_index, 1);
    let requests = server.requests_for("/healthy");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].range.is_none(),
        "the overrun bytes were rolled back to zero"
    );
    assert_eq!(target.read(), healthy);

    // The verdict's kind, via exhaustion. The exact received count
    // depends on where the overflowing chunk crossed the advertised
    // total; the bounds do not.
    let (server2, target2) = fixture(
        vec![MockRoute {
            path: "/overrun",
            behavior: Behavior::OverrunChunked {
                body: std::sync::Arc::new(overrun.clone()),
                advertise_total: 500,
            },
        }],
        "overrun-only",
    )
    .await;
    let err = downloader()
        .download(
            DownloadRequest {
                candidates: vec![server2.url("/overrun")],
                target: target2.path.clone(),
                expected_size: None,
            },
            None,
        )
        .await
        .expect_err("overrun-only candidate must fail");
    let DownloadError::AllCandidatesFailed { attempts } = &err else {
        panic!("expected all-candidates-failed, got: {err:?}");
    };
    assert!(
        matches!(
            attempts[0].kind,
            CandidateFailureKind::Overflow {
                received,
                advertised_total: 500
            } if received > 500 && received <= 800
        ),
        "overrun verdict: {:?}",
        attempts[0].kind
    );
    assert_eq!(
        part_len(&target2),
        0,
        "the rollback restored the pre-attempt length"
    );
}
