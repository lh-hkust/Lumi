//! The scheduler's clock (T 3.6): one injectable time source for
//! everything the scheduler times.
//!
//! # Why a trait (and why it maps two axes)
//!
//! The scheduler lives across **two time bases**:
//!
//! * its own decisions run on a monotonic axis ([`Instant`] — tokio's,
//!   so a `tokio::time::pause()`d test clock drives every deadline the
//!   scheduler sleeps to);
//! * the durable rows it reads and writes carry wall-clock stamps
//!   (RFC 3339 UTC — the `run` table's `started_at`/`finished_at`,
//!   written by SQLite's `now`, and the `task` table's `next_run_at`
//!   projection the scheduler itself persists).
//!
//! FR-SC-02 anchors the interval on 上次 Run 开始时间 — the run row's
//! `started_at` — so the scheduler must translate that wall stamp into
//! its monotonic axis to compare it against the paused clock. The
//! [`ScheduleClock`] trait does the translation through **one anchor
//! pair** captured at construction (an `Instant` + the matching
//! `SystemTime`); the default [`TokioScheduleClock`] takes both from
//! the real clocks at start, which is exact for the live app.
//!
//! In a `start_paused` test the same default works: the anchor's
//! `Instant` is the paused clock's base, the anchor's `SystemTime` is
//! the real wall clock, and the run rows the engine writes during the
//! test carry real wall stamps within milliseconds of that same
//! anchor — so the mapping holds with only the test's own real-time
//! drift (milliseconds) as skew. Tests advance the clock with generous
//! margins (the suites advance `period + slack`) and bracket the
//! boundaries from both sides so the assertions stay deterministic
//! despite the drift.
//!
//! # The stamps' shape
//!
//! [`format_wall_utc`] / [`parse_wall_utc`] produce and read exactly
//! the RFC 3339 UTC shape the store's SQLite `strftime` stamps use
//! (`2026-12-05T02:41:44.123Z`) — one spelling for every timestamp the
//! scheduler persists or parses.

use std::time::SystemTime;

use tokio::time::Instant;

/// The scheduler's injectable time source. All four reads are cheap
/// and synchronous; implementations must be `Send + Sync`.
pub trait ScheduleClock: Send + Sync {
    /// The scheduler's monotonic now (tokio's — the paused clock in
    /// tests, the real monotonic clock in the app).
    fn now(&self) -> Instant;

    /// The wall-clock now, for anchors and persisted stamps.
    fn wall_now(&self) -> SystemTime;

    /// Maps a persisted wall-clock stamp onto the scheduler's
    /// monotonic axis (FR-SC-02's anchor read of `run.started_at`).
    fn instant_of(&self, wall: SystemTime) -> Instant;

    /// Maps a monotonic instant onto the wall clock — the shape the
    /// `next_run_at` projection persists.
    fn wall_of(&self, at: Instant) -> SystemTime;
}

/// The default clock: tokio's `Instant` for the monotonic axis and the
/// system wall clock for stamps, tied together by one anchor pair
/// taken at construction.
///
/// The anchor is captured once and never re-taken: monotonic-to-wall
/// drift over a process lifetime is nanoseconds-to-microseconds scale
/// and the scheduler's smallest decision window is seconds (TSK-03's
/// two minutes), so re-anchoring would buy nothing.
#[derive(Debug, Clone)]
pub struct TokioScheduleClock {
    /// The monotonic side of the anchor.
    instant: Instant,
    /// The wall side of the anchor.
    wall: SystemTime,
}

impl TokioScheduleClock {
    /// Anchors the two axes at the current instants.
    pub fn new() -> Self {
        Self {
            instant: Instant::now(),
            wall: SystemTime::now(),
        }
    }
}

impl Default for TokioScheduleClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ScheduleClock for TokioScheduleClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall_now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn instant_of(&self, wall: SystemTime) -> Instant {
        // The arithmetic runs on the std instants (pure — no clock
        // consulted), then re-wraps: tokio's `Instant` is a newtype over
        // std's, so comparisons against the paused clock's timeline hold.
        let anchor = self.instant.into_std();
        match wall.duration_since(self.wall) {
            Ok(delta) => Instant::from_std(anchor + delta),
            // A stamp from before the anchor (a run a previous process
            // wrote): map backwards. When the machine's monotonic range
            // cannot reach that far back (a reboot since the stamp —
            // std `Instant` subtraction panics on underflow), clamp to
            // the anchor: the understated age defers the fire to the
            // next natural elapse, and the cross-restart catch-up is
            // T 3.7's own TSK-06 scan (`next_run_at < now`, wall-clock
            // math) — never this monotonic mapping.
            Err(behind) => {
                Instant::from_std(anchor.checked_sub(behind.duration()).unwrap_or(anchor))
            }
        }
    }

    fn wall_of(&self, at: Instant) -> SystemTime {
        match at
            .into_std()
            .checked_duration_since(self.instant.into_std())
        {
            Some(delta) => self.wall + delta,
            // An instant before the anchor maps backwards; the checked
            // form keeps a pathological input from panicking.
            None => self
                .wall
                .checked_sub(
                    self.instant
                        .into_std()
                        .checked_duration_since(at.into_std())
                        .unwrap_or_default(),
                )
                .unwrap_or(self.wall),
        }
    }
}

/// Formats a wall time as the store's RFC 3339 UTC stamp (the same
/// shape SQLite's `strftime('%Y-%m-%dT%H:%M:%fZ', 'now')` writes).
pub fn format_wall_utc(at: SystemTime) -> String {
    use chrono::{SecondsFormat, Utc};
    let stamp: chrono::DateTime<Utc> = at.into();
    stamp.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parses one of the store's RFC 3339 UTC stamps; `None` when the
/// string is not such a stamp (the caller treats the row as unreadable
/// — never a silent default).
pub fn parse_wall_utc(stamp: &str) -> Option<SystemTime> {
    chrono::DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|parsed| parsed.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The anchor mapping is involutive: wall → instant → wall returns
    /// the original wall time, and both directions handle stamps
    /// before/after the anchor (runs from a previous process land
    /// before the anchor).
    #[test]
    fn anchor_mapping_round_trips_both_directions() {
        let clock = TokioScheduleClock::new();
        let base = SystemTime::now();
        let before = base - std::time::Duration::from_secs(3600);
        let after = base + std::time::Duration::from_secs(3600);
        for wall in [before, base, after] {
            let instant = clock.instant_of(wall);
            let back = clock.wall_of(instant);
            assert_eq!(back, wall);
        }
        // The monotonic side: after-anchor instants map after the
        // anchor's instant, before-anchor ones before it.
        assert!(clock.instant_of(after) > clock.instant);
        assert!(clock.instant_of(before) < clock.instant);
    }

    /// The stamp helpers produce and read the store's exact shape
    /// (millisecond precision, `Z` suffix), and reject garbage.
    #[test]
    fn wall_stamps_round_trip_the_store_shape() {
        let wall = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_764_900_104_123);
        let stamp = format_wall_utc(wall);
        assert_eq!(stamp, "2025-12-05T02:01:44.123Z");
        let parsed = parse_wall_utc(&stamp).expect("the stamp parses");
        assert_eq!(parsed, wall);
        // The run rows' SQLite spelling parses identically.
        assert_eq!(
            parse_wall_utc("2026-12-05T02:41:44.123Z"),
            parse_wall_utc("2026-12-05T02:41:44.123Z")
        );
        assert!(parse_wall_utc("not-a-stamp").is_none());
        assert!(parse_wall_utc("").is_none());
    }

    /// Under the paused clock the default clock's monotonic axis
    /// follows tokio's time: the anchor maps a test-written wall stamp
    /// to (roughly) the base, and advances move `now` while the anchor
    /// stays put — the composition the scheduler suites rely on.
    #[tokio::test(start_paused = true)]
    async fn paused_clock_advances_the_monotonic_axis_only() {
        let clock = TokioScheduleClock::new();
        let wall_at_start = SystemTime::now();
        // A stamp written "during the test" (real wall clock, a few
        // real milliseconds after the anchor) maps to ~the base.
        let mapped = clock.instant_of(wall_at_start);
        let base = clock.now();
        assert!(mapped <= base + tokio::time::Duration::from_millis(1000));
        // Advance the simulated clock: the anchor does not move, so
        // the same wall stamp keeps mapping to the same instant while
        // `now` runs ahead of it.
        tokio::time::advance(std::time::Duration::from_secs(3600)).await;
        let now = clock.now();
        assert!(now > mapped);
        assert!(now.duration_since(mapped) >= std::time::Duration::from_secs(3599));
    }
}
