//! Error surface of the streaming downloader (T 1.5).
//!
//! Two layers of failure, deliberately kept apart:
//!
//! * [`CandidateFailure`] — one candidate (one PCDN node URL) failed.
//!   The caller-facing [`super::StreamingDownloader`] treats these as
//!   *switchable*: the next candidate is tried, resuming from the bytes
//!   already in the `.part` file. The kinds stay plain data (no nested
//!   `reqwest::Error`) so `Display` can never leak a signed media URL
//!   into logs — the redact-by-construction stance of the logging
//!   standards (`utils/redact.rs` is the sink-side backstop, not the
//!   first line of defense).
//! * [`DownloadError`] — terminal for this call. Either every candidate
//!   failed (all attempts attached for readable diagnostics), or the
//!   failure is not a network problem at all (caller-authoritative size
//!   mismatch, local disk I/O, bad usage).
//!
//! This is the storage/acquisition layer's own error — it is *not* the
//! platform layer's `AdapterError` (T 1.1). Adapter errors talk about
//! platform APIs and paid/DRM gates; this enum talks about bytes on
//! wires and bytes on disk. The T 1.8 pipeline maps both to user-facing
//! copy at its boundary.

use std::fmt;
use std::time::Duration;

/// Which local filesystem step an [`DownloadError::Io`] failed at.
///
/// The stage is part of the message because "I/O error" alone says
/// nothing to a reader of the daily log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoStage {
    /// Reading the existing `.part` file's state (length probe).
    InspectPart,
    /// Creating the target's parent directory.
    CreateDir,
    /// Truncating the `.part` file back to a known-good prefix.
    TruncatePart,
    /// Writing/flushing the `.part` body — this stage also covers the
    /// lazy first open of the file (`ensure_open` fires inside the
    /// first write or the closing sync), so "open" is deliberately
    /// not a stage of its own: no failure surface exists that is not
    /// already one of write/truncate/sync.
    WritePart,
    /// `sync_all` before the final rename.
    SyncPart,
    /// The same-directory atomic rename `.part` → target.
    Rename,
}

impl fmt::Display for IoStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            IoStage::InspectPart => "reading the .part file state",
            IoStage::CreateDir => "creating the target directory",
            IoStage::TruncatePart => "truncating the .part file",
            IoStage::WritePart => "writing the .part file",
            IoStage::SyncPart => "syncing the .part file",
            IoStage::Rename => "renaming the .part file into place",
        };
        f.write_str(name)
    }
}

/// Why a single candidate was abandoned. Plain data by design — see the
/// module docs for the redaction rationale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateFailureKind {
    /// The TCP/TLS connection failed or timed out. Includes unparsable
    /// candidate URLs (reqwest rejects them at send time).
    Connect {
        /// Sanitized leaf detail (no URL; e.g. "connection timed out").
        detail: String,
    },
    /// Response headers did not arrive within
    /// `connect_timeout + read_gap_timeout` (headers hang).
    HeadersTimeout { budget: Duration },
    /// The HTTP status was not usable for a body (4xx/5xx; 416 has its
    /// own handling and surfaces through other kinds).
    Status { code: u16 },
    /// The body read failed mid-stream (connection reset, incomplete
    /// message after `Content-Length`, …).
    Stream {
        /// Sanitized leaf detail (no URL).
        detail: String,
    },
    /// No body chunk arrived within the read-gap timeout — the
    /// watchdog budget between consecutive chunks.
    ReadGapTimeout { budget: Duration },
    /// Sustained receive rate stayed below the throughput floor for a
    /// full sliding window (PCDN slow node).
    ThroughputFloor {
        /// Configured floor, bytes per second.
        floor_bps: u64,
        /// Rate actually observed over the last window.
        observed_bps: u64,
        /// The window both numbers refer to.
        window: Duration,
    },
    /// The server honored `Range` (`206`) but from a different offset
    /// than requested — a confused node, not a resumable state. `served`
    /// is `None` when the `206` carried no usable `Content-Range` at
    /// all.
    RangeMismatch { requested: u64, served: Option<u64> },
    /// The `.part` file is longer than the candidate's advertised total
    /// (stale `.part` from a different resource). The `.part` was reset
    /// and the candidate abandoned.
    PartExceedsTotal { part_len: u64, total: u64 },
    /// The stream ended cleanly before the advertised total (chunked
    /// transfer that stops early). The received prefix stays in the
    /// `.part` for the next candidate to continue via `Range`.
    Truncated {
        received: u64,
        advertised_total: u64,
    },
    /// The candidate sent more body bytes than it advertised. Nothing
    /// from this candidate is trusted; the `.part` is restored to its
    /// pre-attempt length.
    Overflow {
        received: u64,
        advertised_total: u64,
    },
}

impl fmt::Display for CandidateFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect { detail } => {
                write!(f, "connection failed ({detail})")
            }
            Self::HeadersTimeout { budget } => {
                write!(f, "no response headers within {:.1}s", budget.as_secs_f64())
            }
            Self::Status { code } => write!(f, "HTTP {code}"),
            Self::Stream { detail } => write!(f, "stream failed ({detail})"),
            Self::ReadGapTimeout { budget } => write!(
                f,
                "no data for {:.1}s (read-gap timeout)",
                budget.as_secs_f64()
            ),
            Self::ThroughputFloor {
                floor_bps,
                observed_bps,
                window,
            } => write!(
                f,
                "slow node: {}/s over the last {:.0}s, below the {}KB/s floor",
                format_rate(*observed_bps),
                window.as_secs_f64(),
                floor_bps / 1024
            ),
            Self::RangeMismatch { requested, served } => match served {
                Some(served) => {
                    write!(
                        f,
                        "server resumed at byte {served} but {requested} was requested"
                    )
                }
                None => write!(
                    f,
                    "server sent 206 without a usable resume offset ({requested} requested)"
                ),
            },
            Self::PartExceedsTotal { part_len, total } => write!(
                f,
                "stale .part ({part_len} bytes) longer than the {total}-byte resource; reset"
            ),
            Self::Truncated {
                received,
                advertised_total,
            } => write!(
                f,
                "stream ended at {received} of {advertised_total} advertised bytes"
            ),
            Self::Overflow {
                received,
                advertised_total,
            } => write!(
                f,
                "server sent {received} bytes past its advertised {advertised_total}"
            ),
        }
    }
}

/// One abandoned candidate: which one, why, and how many bytes it
/// managed to add to the `.part` before failing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateFailure {
    /// 0-based index into [`super::DownloadRequest::candidates`].
    pub index: usize,
    /// Scheme://host/path label — the query string is dropped, because
    /// PCDN URLs sign access in query parameters and those must not
    /// reach logs or error text.
    pub label: String,
    /// Why this candidate was abandoned.
    pub kind: CandidateFailureKind,
    /// Bytes this candidate appended to the `.part` before failing
    /// (kept there for the next candidate to resume from).
    pub bytes_appended: u64,
}

/// Terminal failure of a whole download call.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    /// The request listed no candidates.
    #[error("no download candidates were provided")]
    NoCandidates,
    /// The downloader configuration is unusable (zero chunk size, …).
    #[error("invalid downloader configuration: {reason}")]
    InvalidConfig { reason: String },
    /// The completed file's size disagrees with the caller-authoritative
    /// `expected_size`. Retrying other candidates cannot change the
    /// resource's size, so this is terminal rather than switchable.
    #[error("downloaded {actual} bytes but expected {expected}")]
    SizeMismatch { expected: u64, actual: u64 },
    /// Every candidate failed; `attempts` keeps each failure for
    /// readable diagnostics (the `.part` file is left in place so a
    /// later retry resumes via `Range`).
    #[error("all {} candidates failed: {}", attempts.len(), summarize_attempts(attempts))]
    AllCandidatesFailed {
        /// Per-candidate failures, in candidate order.
        attempts: Vec<CandidateFailure>,
    },
    /// Local filesystem failure (never a network problem — candidate
    /// switching cannot help).
    #[error("{stage}: {source}")]
    Io {
        /// Which step failed.
        stage: IoStage,
        /// The underlying filesystem error.
        #[source]
        source: std::io::Error,
    },
}

/// One line joining the per-candidate reasons for
/// [`DownloadError::AllCandidatesFailed`].
fn summarize_attempts(attempts: &[CandidateFailure]) -> String {
    attempts
        .iter()
        .map(|a| a.kind.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Formats a byte-per-second rate for humans (KiB/s when it round-trips
/// cleanly, raw bytes otherwise).
fn format_rate(bps: u64) -> String {
    if bps >= 1024 && bps.is_multiple_of(1024) {
        format!("{}KiB", bps / 1024)
    } else {
        format!("{bps}B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins [`format_rate`]'s two branches on both sides of the 1024
    /// boundary: an exact KiB multiple renders as an integer KiB figure,
    /// everything else stays raw bytes — no rounding, no unit promotion
    /// past KiB, and no truncation at the top of the range.
    ///
    /// The `is_multiple_of(1024)` spelling is clippy 1.98's rewrite of
    /// `bps % 1024 == 0` (`manual_is_multiple_of`, pure equivalence), so
    /// the boundary rows below (1023 / 1024 / 2048 / 1536) are what keeps
    /// the two spellings equivalent — a `>` instead of `>=`, or a
    /// `% 2048`, breaks exactly one of them.
    #[test]
    fn format_rate_rounds_exact_kib_multiples_only() {
        // Below the branch's floor: 0 is trivially a multiple of 1024 but
        // must never render as "0KiB"; 1023 is the last byte row.
        assert_eq!(format_rate(0), "0B");
        assert_eq!(format_rate(1), "1B");
        assert_eq!(format_rate(1023), "1023B");
        // The boundary itself and the multiples above it.
        assert_eq!(format_rate(1024), "1KiB");
        assert_eq!(format_rate(2048), "2KiB");
        // A non-multiple inside the KiB range (1.5KiB) stays unfudged —
        // no "1.5KiB", no rounding to "2KiB".
        assert_eq!(format_rate(1536), "1536B");
        assert_eq!(format_rate(5000), "5000B");
        // No unit promotion: a MiB-sized exact multiple is still KiB.
        assert_eq!(format_rate(1024 * 1024), "1024KiB");
        // The top of the range. `u64::MAX % 1024 == 1023`, so the maximum
        // itself is NOT a KiB multiple and the largest one is one KiB
        // below it; neither path may overflow.
        assert_eq!(format_rate(u64::MAX), format!("{}B", u64::MAX));
        let largest_kib_multiple = u64::MAX - (u64::MAX % 1024);
        assert_eq!(
            format_rate(largest_kib_multiple),
            format!("{}KiB", largest_kib_multiple / 1024)
        );
    }
}
