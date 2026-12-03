//! Throttled byte-progress reporting (T 1.5 / FB-01).
//!
//! The download loop counts every network byte the moment it arrives,
//! but UI-facing progress events are merged: at most one event per
//! `min_interval` (100ms by default, FB-01 — a 60fps UI must not be
//! fed one event per TCP segment). The sink is a bounded `mpsc`
//! channel written with `try_send`, so a slow consumer can never
//! stall the download; a dropped event loses nothing because every
//! event carries *cumulative* byte counts — the next one catches the
//! consumer up.
//!
//! Emission contract:
//!
//! * one event when the transfer starts (the resume-inclusive count
//!   already in the `.part` file, so a resumed download shows its
//!   starting position immediately);
//! * during the transfer, an event only when `min_interval` has
//!   elapsed since the previous one;
//! * one final event when the transfer completes successfully.
//!
//! The failure path deliberately emits nothing: terminal states are a
//! different signal (T 1.8's pipeline event), and the last throttled
//! count already reflects how far the bytes got.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

/// One throttled progress snapshot.
///
/// Cumulative by design — see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressEvent {
    /// Bytes of the resource on disk for this download so far
    /// (resume-inclusive: a download resuming at 50KB starts by
    /// reporting 50KB).
    pub downloaded: u64,
    /// The resource's total size when known (caller-declared
    /// `expected_size`, or `Content-Length`/`Content-Range` from the
    /// serving node), so consumers can render a percentage.
    pub total: Option<u64>,
}

/// Emits [`ProgressEvent`]s at an FB-01-bounded rate.
///
/// Constructed per download call; the download loop feeds every
/// network byte and the throttle decides what actually reaches the
/// channel.
pub(crate) struct ProgressThrottle {
    /// Minimum spacing between events (FB-01: 100ms in production).
    min_interval: Duration,
    /// When the last event was emitted; `None` until the first.
    last_emit: Option<Instant>,
    /// The sink. Bounded; overflow drops the event, never blocks.
    sink: mpsc::Sender<ProgressEvent>,
    /// Cumulative downloaded bytes (resume-inclusive).
    downloaded: u64,
    /// Total size when known; reported on every event.
    total: Option<u64>,
}

impl ProgressThrottle {
    /// Creates a throttle that starts counting at `downloaded` bytes.
    pub(crate) fn new(
        min_interval: Duration,
        sink: mpsc::Sender<ProgressEvent>,
        downloaded: u64,
        total: Option<u64>,
    ) -> Self {
        Self {
            min_interval,
            last_emit: None,
            sink,
            downloaded,
            total,
        }
    }

    /// Records `delta` newly received network bytes. Counts always
    /// update even when no event is emitted — the next event reports
    /// the truth.
    pub(crate) fn on_bytes(&mut self, now: Instant, delta: u64) {
        self.downloaded = self.downloaded.saturating_add(delta);
        if let Some(last) = self.last_emit {
            if now.duration_since(last) < self.min_interval {
                return;
            }
        }
        self.emit(now);
    }

    /// Updates the known total (the serving node may reveal it after
    /// the request — `Content-Length`/`Content-Range`), so subsequent
    /// events carry it.
    pub(crate) fn set_total(&mut self, total: Option<u64>) {
        self.total = total;
    }

    /// The transfer-start event: emitted unconditionally, the caller
    /// invokes it once when the download begins.
    pub(crate) fn emit_initial(&mut self, now: Instant) {
        self.emit(now);
    }

    /// Emits the final event unconditionally (success path) — a
    /// completed download's last count must always reach the consumer
    /// even when the final chunk landed inside the throttle window.
    pub(crate) fn emit_final(&mut self, now: Instant) {
        self.emit(now);
    }

    /// Writes one snapshot to the channel. `try_send`, never `send`:
    /// progress is a mergeable signal, and the download must never
    /// wait on the UI.
    fn emit(&mut self, now: Instant) {
        let _ = self.sink.try_send(ProgressEvent {
            downloaded: self.downloaded,
            total: self.total,
        });
        self.last_emit = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Collects everything the throttle emitted so far.
    fn drain(rx: &mut mpsc::Receiver<ProgressEvent>) -> Vec<ProgressEvent> {
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            out.push(event);
        }
        out
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_within_the_interval_are_merged() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut throttle = ProgressThrottle::new(Duration::from_millis(100), tx, 0, Some(1000));
        throttle.emit_initial(tokio::time::Instant::now()); // t=0
                                                            // 900 bytes in 50ms of sub-interval arrivals: all merged.
        for _ in 0..9 {
            tokio::time::advance(Duration::from_millis(5)).await;
            throttle.on_bytes(tokio::time::Instant::now(), 100);
        }
        let events = drain(&mut rx);
        assert_eq!(events.len(), 1, "only the initial event so far");
        assert_eq!(
            events[0],
            ProgressEvent {
                downloaded: 0,
                total: Some(1000)
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_interval_elapsed_emits_the_merged_total() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut throttle = ProgressThrottle::new(Duration::from_millis(100), tx, 0, None);
        throttle.emit_initial(tokio::time::Instant::now()); // t=0
                                                            // Sub-interval arrivals up to t=99ms: merged…
        for _ in 0..9 {
            tokio::time::advance(Duration::from_millis(10)).await;
            throttle.on_bytes(tokio::time::Instant::now(), 7);
        }
        // …but exactly 100ms since the last emit is an elapsed
        // interval: the arrival at t=100 emits the merged 63 bytes.
        tokio::time::advance(Duration::from_millis(10)).await; // t=100
        throttle.on_bytes(tokio::time::Instant::now(), 7);
        let events = drain(&mut rx);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].downloaded, 70);
        // The next byte, still inside the new window, merges again.
        tokio::time::advance(Duration::from_millis(50)).await; // t=150
        throttle.on_bytes(tokio::time::Instant::now(), 1);
        assert_eq!(drain(&mut rx).len(), 0);
        // …until the window elapses once more.
        tokio::time::advance(Duration::from_millis(50)).await; // t=200
        throttle.on_bytes(tokio::time::Instant::now(), 1);
        let events = drain(&mut rx);
        assert_eq!(events[0].downloaded, 72);
    }

    #[tokio::test(start_paused = true)]
    async fn final_event_always_reaches_the_consumer() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut throttle = ProgressThrottle::new(Duration::from_millis(100), tx, 0, None);
        throttle.emit_initial(tokio::time::Instant::now()); // t=0
                                                            // An event lands at t=50 (not yet — merged), bytes arrive, and
                                                            // the transfer finishes at t=60, inside the window.
        tokio::time::advance(Duration::from_millis(60)).await;
        throttle.on_bytes(tokio::time::Instant::now(), 500);
        throttle.emit_final(tokio::time::Instant::now());
        let events = drain(&mut rx);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].downloaded, 500, "final count despite the window");
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_channel_neither_panics_nor_blocks() {
        // Capacity 1: the initial event fills the channel; further
        // events must be dropped silently, never blocking or panicking.
        let (tx, mut rx) = mpsc::channel(1);
        let mut throttle = ProgressThrottle::new(Duration::from_millis(100), tx, 0, None);
        throttle.emit_initial(tokio::time::Instant::now()); // fills capacity
        for i in 0..5 {
            tokio::time::advance(Duration::from_millis(100)).await;
            throttle.on_bytes(tokio::time::Instant::now(), 10);
            assert_eq!(throttle.downloaded, 10 * (i as u64 + 1));
        }
        // Only the initial event survived; the count kept tracking.
        assert_eq!(drain(&mut rx).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn total_is_reported_once_revealed() {
        let (tx, mut rx) = mpsc::channel(64);
        let mut throttle = ProgressThrottle::new(Duration::from_millis(100), tx, 0, None);
        throttle.emit_initial(tokio::time::Instant::now());
        // The serving node reveals the size after the first bytes.
        throttle.set_total(Some(4242));
        tokio::time::advance(Duration::from_millis(100)).await;
        throttle.on_bytes(tokio::time::Instant::now(), 1);
        let events = drain(&mut rx);
        assert_eq!(events[1].total, Some(4242));
    }
}
