//! Throughput-floor monitoring for candidate streams (T 1.5).
//!
//! The 20KB/s floor exists to drop PCDN nodes that accept the request
//! and then trickle bytes forever — a node like that holds a download
//! slot for hours while a healthy mirror sits unused in the candidate
//! list. The rule: sustain an average below the floor over a full
//! sliding window and the candidate is abandoned for the next one.
//!
//! False-kill protection — the parameters and the reasons:
//!
//! * **Full-window requirement.** The rate is only evaluated once
//!   `window` seconds have passed since the *first byte* of this
//!   candidate's stream. TCP slow-start, a cold TLS handshake, or a
//!   congested first second can make any real node look slow over a
//!   partially-filled window; no verdict is issued until the stream
//!   has a full window of observations behind it.
//! * **Verdict on arrival only.** A stream that goes fully silent is
//!   the read-gap watchdog's case (60s without a single chunk), not
//!   the floor's. The floor is judged on bytes that actually arrived;
//!   the next arrival re-evaluates the whole window, so a node that
//!   bursts once per window still trips as soon as one full window
//!   worth of arrivals fits below the floor.
//! * **Strictly-below comparison.** A node sitting *exactly* on the
//!   floor is not killed — only sustained rates strictly below it.
//! * **Fresh verdict per evaluation.** Each arrival recomputes the
//!   verdict from the current window only, so a slow first window
//!   cannot get a stream evicted after it recovers.
//! * **Fresh monitor per candidate.** The downloader creates a new
//!   monitor per candidate attempt, so a slow node's history can never
//!   get the next candidate evicted.
//!
//! Window default is 10s: long enough that a healthy node's transient
//! congestion dip cannot dominate the window (the whole window has to
//! be slow to trip), short enough that a 20KB/s floor abandons a
//! hopeless node after one fair chance to recover.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

/// Sliding-window receive-rate monitor for one candidate stream.
#[derive(Debug)]
pub(crate) struct ThroughputFloor {
    /// Window length both for pruning and for the full-window gate.
    window: Duration,
    /// Floor in bytes per second (strictly-below trips).
    floor_bps: u64,
    /// When the first byte of this stream arrived — the full-window
    /// gate is measured from here, not from connection start.
    first_arrival: Option<Instant>,
    /// (arrival time, bytes) pairs within the last window, oldest
    /// first. Only kept within the window, so the deque stays small
    /// even for long transfers.
    arrivals: VecDeque<(Instant, u64)>,
    /// Sum of `arrivals` byte counts — kept incrementally so each
    /// verdict is O(1) amortized, not O(window) per chunk.
    window_bytes: u64,
    /// The most recent evaluation's verdict — `Some` only while the
    /// last full window was below the floor.
    tripped: Option<ThroughputVerdict>,
}

/// The measured verdict that tripped the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThroughputVerdict {
    /// Rate actually observed over the last full window, bytes/second
    /// (rounded up — this is the conservative direction for a number
    /// that gets compared against the floor in messages).
    pub observed_bps: u64,
    /// The floor that was violated.
    pub floor_bps: u64,
    /// The window both refer to.
    pub window: Duration,
}

impl ThroughputFloor {
    /// Creates a monitor for one candidate stream.
    pub(crate) fn new(window: Duration, floor_bps: u64) -> Self {
        Self {
            window,
            floor_bps,
            first_arrival: None,
            arrivals: VecDeque::new(),
            window_bytes: 0,
            tripped: None,
        }
    }

    /// Records a body-chunk arrival and re-evaluates the floor. The
    /// download loop reads [`Self::tripped`] after each chunk.
    pub(crate) fn on_bytes(&mut self, now: Instant, len: u64) {
        if self.first_arrival.is_none() {
            self.first_arrival = Some(now);
        }
        self.arrivals.push_back((now, len));
        self.window_bytes += len;

        // Prune arrivals older than the window. An arrival *exactly*
        // one window old still counts as a boundary sample, matching
        // the inclusive window [now - window, now].
        while let Some((at, len)) = self.arrivals.front() {
            if now.duration_since(*at) > self.window {
                self.window_bytes -= len;
                self.arrivals.pop_front();
            } else {
                break;
            }
        }

        // Full-window gate: no verdict until the stream has a full
        // window of observations behind it.
        let Some(start) = self.first_arrival else {
            return;
        };
        if now.duration_since(start) < self.window {
            return;
        }

        let observed_bps = self.window_bytes as f64 / self.window.as_secs_f64();
        self.tripped = if observed_bps < self.floor_bps as f64 {
            Some(ThroughputVerdict {
                observed_bps: observed_bps.ceil() as u64,
                floor_bps: self.floor_bps,
                window: self.window,
            })
        } else {
            None
        };
    }

    /// The most recent floor verdict, if the last full window was
    /// below the floor.
    pub(crate) fn tripped(&self) -> Option<ThroughputVerdict> {
        self.tripped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives the monitor under tokio's paused clock so window math is
    /// exact: `tick` advances virtual time, then `len` bytes arrive.
    async fn drive(monitor: &mut ThroughputFloor, tick_ms: u64, len: u64) {
        if tick_ms > 0 {
            tokio::time::advance(Duration::from_millis(tick_ms)).await;
        }
        monitor.on_bytes(tokio::time::Instant::now(), len);
    }

    #[tokio::test(start_paused = true)]
    async fn no_verdict_before_the_window_fills() {
        // 1KB every 100ms is 10KB/s — far below a 20KB/s floor — but
        // until a full 1s window of observations exists, the gate
        // stays closed and nothing trips.
        let mut slow_start = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        drive(&mut slow_start, 0, 1024).await; // first byte at t=0
        for _ in 0..9 {
            drive(&mut slow_start, 100, 1024).await; // t=100..900ms
        }
        assert!(slow_start.tripped().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn sustained_rate_below_floor_trips_after_full_window() {
        let mut slow = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        // 2KB every 200ms = 10KB/s, strictly below 20KB/s.
        drive(&mut slow, 0, 2 * 1024).await; // first byte at t=0
        for _ in 0..5 {
            drive(&mut slow, 200, 2 * 1024).await; // t=200..1000ms
        }
        let verdict = slow.tripped().expect("floor must trip at 10KB/s");
        assert_eq!(verdict.floor_bps, 20 * 1024);
        // The inclusive window [0, 1s] covers six arrivals (t=0 is
        // exactly one window old, so it is still a boundary sample):
        // 12KiB/s, still strictly below the 20KB/s floor.
        assert_eq!(verdict.observed_bps, 12 * 1024);
    }

    #[tokio::test(start_paused = true)]
    async fn healthy_rate_never_trips() {
        let mut healthy = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        // 8KB every 50ms = 160KB/s — five seconds of it.
        drive(&mut healthy, 0, 8 * 1024).await;
        for _ in 0..99 {
            drive(&mut healthy, 50, 8 * 1024).await;
        }
        assert!(healthy.tripped().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn exactly_at_the_floor_does_not_trip() {
        // 20480 bytes over one full 1s window is *exactly* the 20KB/s
        // floor: the comparison is strictly-below.
        let mut at_floor = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        drive(&mut at_floor, 0, 20 * 1024).await; // t=0
        drive(&mut at_floor, 1000, 0).await; // window exactly full
        assert!(at_floor.tripped().is_none());
        // One byte into the next window the boundary sample ages out
        // and the verdict flips the other way.
        drive(&mut at_floor, 1, 0).await;
        assert!(at_floor.tripped().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn burst_then_silence_trips_on_next_arrival() {
        // A node that bursts once then goes quiet: pure silence is the
        // read-gap watchdog's case, but the moment anything arrives
        // again the window sees only the trickle.
        let mut bursty = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        drive(&mut bursty, 0, 64 * 1024).await; // healthy burst at t=0
        drive(&mut bursty, 2000, 1024).await; // 2s later, 1KB
        let verdict = bursty.tripped().expect("must trip");
        // Only the 1KB trickle is inside the last window.
        assert_eq!(verdict.observed_bps, 1024);
    }

    #[tokio::test(start_paused = true)]
    async fn a_recovered_window_no_longer_trips() {
        // A slow first window followed by healthy traffic: each
        // arrival recomputes the verdict, so recovery clears it.
        let mut recovering = ThroughputFloor::new(Duration::from_secs(1), 20 * 1024);
        drive(&mut recovering, 0, 2 * 1024).await; // first byte
        for _ in 0..5 {
            drive(&mut recovering, 200, 2 * 1024).await; // slow window
        }
        assert!(recovering.tripped().is_some(), "first window is slow");
        // Then the stream speeds up: 8KB every 50ms.
        for _ in 0..40 {
            drive(&mut recovering, 50, 8 * 1024).await;
        }
        assert!(recovering.tripped().is_none(), "healthy window clears it");
    }
}
