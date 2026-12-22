//! The foreground-load adaptive shrink (T 4.7 / FR-SC-08 / TSK-13).
//!
//! The host's foreground work outranks the collector: when the CPU
//! stays above 60% for a minute, the global run-concurrency gate
//! yields one slot (下限 1); when the load has stayed recovered for
//! five minutes, the gate returns to the user's configured limit.
//! The shrink never interrupts a running Run — the engine's
//! [`ConcurrencyGate`] is adjusted, and its established semantics
//! (growth wakes parked executors, shrinkage reclaims slots from
//! *finishing* runs, in-flight bodies are never killed) are exactly
//! TSK-13's "只影响新入闸" — this module adds no run-lifecycle
//! behavior of its own.
//!
//! # The shape
//!
//! * [`ShrinkDetector`] — the pure decision core (clock-injected,
//!   point-sample-driven): a sustained-high window that arms at the
//!   first high sample and fires exactly once per episode at
//!   [`SHRINK_SUSTAIN`], then a recovery window that arms at the
//!   first recovered sample and ends the episode at
//!   [`SHRINK_RECOVER`]. Jitter (high/low flapping) never satisfies
//!   either window — every non-qualifying sample resets the armed
//!   instant. An unreadable sample (`None`) never moves either
//!   window: 取不到数据不收缩 (the cross-task T 4.6 rule — while no
//!   scheduler runs there is no sampler, so no data, so no shrink;
//!   once activation starts the sampler the logic takes effect on
//!   its own).
//! * [`start`] — the background monitor: a 1s tick (the judge's
//!   cadence) that reads the **Phase 3 data source**'s point sample
//!   ([`IdleSource::cpu_sample`], the same shared production source
//!   the idle judge polls — one sampling stack, never a second one),
//!   consults the detector, and applies the transitions to the gate
//!   and the tray mark.
//! * [`stop`] — the shutdown half: wakes the monitor, which restores
//!   the gate to the configured limit and clears the mark before it
//!   exits (a shrunk gate must not outlive its monitor — the same
//!   self-cleaning stance `stop_scheduler` applies to the breaker
//!   cooldown overrides).
//!
//! The monitor rides the **scheduler's lifecycle** (T 4.6 / ACT-04):
//! `scheduler_lifecycle::ensure_started` starts it together with the
//! idle sampler, `stop_scheduler` stops it. Unactivated, neither
//! exists in the process — and with the process's gate left at the
//! persisted limit, exactly as T 2.3's startup wiring left it.
//!
//! # The configured limit vs the effective limit
//!
//! The engine's gate holds one live number; the *configured* one
//! persists under `download.concurrency` (applied at startup,
//! rewritten only by the settings command). The shrink treats the
//! two explicitly:
//!
//! * **Shrink** reads the gate's current limit as the baseline (in
//!   the Normal phase the gate holds the configured value — user or
//!   startup-applied — so the baseline is exact at that instant) and
//!   resizes to `baseline − 1` (floor 1).
//! * **Restore** re-reads the **persisted** limit at the restore
//!   instant, never a remembered snapshot: a user edit during the
//!   episode (persist-then-resize, the settings command's order)
//!   lands in the store and at the gate, so the restore is a no-op
//!   that respects the user's value instead of undoing it. A user
//!   resize during a shrunk episode simply supersedes the episode's
//!   shrink until the next episode.
//! * While the gate runs shrunk, the settings page's live read
//!   (`get_concurrency_limit`) honestly shows the *effective*
//!   (shrunk) value — the status FR-SC-08 asks for; the tray mark is
//!   the same statement without opening settings.
//!
//! # The tray mark (FR-SC-08's 状态提示)
//!
//! The episode's state shows on the tray: an amber mark painted into
//! the icon's bottom-left corner and named in the tooltip — the copy
//! exact per episode state (`tray.load_shrunk` when the gate actually
//! moved, `tray.load_shrunk_floor` when it was already at the floor
//! and nothing further was yielded), composed with the
//! unseen-archives badge (bottom-right) by the one render in
//! `app::tray_badge` — the two marks can never overwrite each other. FR-SC-08 asks for 对用户透明
//! (仅状态提示): **no system notification** — against FR-SH-12's three
//! questions a background self-adjustment fails all three (the user
//! need not know, need not know *now*, has nothing to decide), so
//! the tray mark is the whole surface.
//!
//! No `core/` behavior is added by this module — the gate's resize is
//! the engine's own public surface, the sample seam is the Phase 3
//! source's. The one accepted races: a settings save landing between
//! the shrink's baseline read and its resize (a µs window; the
//! episode's restore re-reads the persisted value and self-heals),
//! and the detector's windows riding the monitor's own tokio clock
//! (paused-clock testable, exactly like every other scheduler seam).

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::Notify;
use tokio::time::{Instant, MissedTickBehavior};

// T 6.2 (FR-MD-02-A3): the badge the monitor repaints lives on the
// (desktop-only) tray icon.
#[cfg(desktop)]
use crate::app::tray_badge;
use crate::core::acquisition::throttle::persisted_limit;
use crate::core::acquisition::{ConcurrencyGate, DEFAULT_CONCURRENCY, MIN_CONCURRENCY};
use crate::core::scheduler::{IdleSource, IDLE_JUDGE_TICK};
use crate::storage::settings::SettingsStore;

// ---------------------------------------------------------------------------
// The TSK-13 thresholds (集中可调, the task-model §4.5 letter)
// ---------------------------------------------------------------------------

/// TSK-13's high-load threshold: the CPU load fraction **strictly
/// above** which a sample counts as high (>60%). A reading of exactly
/// 0.60 is *not* high (the rule says >).
pub const SHRINK_CPU_THRESHOLD: f32 = 0.60;

/// TSK-13's sustain window: high samples must hold continuously for
/// one minute before the gate shrinks.
pub const SHRINK_SUSTAIN: Duration = Duration::from_secs(60);

/// TSK-13's recovery window: the load must stay recovered (at or
/// below the threshold) continuously for five minutes before the
/// gate is restored.
pub const SHRINK_RECOVER: Duration = Duration::from_secs(5 * 60);

/// The monitor's sampling cadence — the idle judge's own (1s): the
/// two consumers of the shared source poll at the cadence the
/// source's guard was dimensioned for.
pub const SHRINK_MONITOR_TICK: Duration = IDLE_JUDGE_TICK;

/// Whether one point sample reads as high load (>60%, strictly; an
/// unreadable sample is never high — 取不到数据不收缩).
pub fn is_high_load(sample: Option<f32>) -> bool {
    sample.is_some_and(|load| load > SHRINK_CPU_THRESHOLD)
}

// ---------------------------------------------------------------------------
// The decision core (clock-injected, table-testable)
// ---------------------------------------------------------------------------

/// What one observed sample asks the wiring to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShrinkAction {
    /// Nothing — the phase is unchanged (or the window is still
    /// arming).
    None,
    /// The high-load window elapsed: shrink the gate by one (floor 1)
    /// and mark the tray.
    Shrink,
    /// The recovery window elapsed: restore the gate to the
    /// configured limit and clear the mark.
    Restore,
}

/// TSK-13's episode state machine: `Normal ⇄ Shrunk` with one armed
/// window per phase.
///
/// * Normal: the first high sample arms the sustain window at its
///   instant; a high sample at or past [`SHRINK_SUSTAIN`] since the
///   arm fires [`ShrinkAction::Shrink`] **once per episode** (持续 1
///   分钟 → 收缩 1 — a *sustained* episode shrinks by one, not by
///   one per minute; the threshold event is the window's elapse, and
///   the episode is over when it fires). Any non-high or unreadable
///   sample disarms (抖动不收缩).
/// * Shrunk: the first recovered sample arms the recovery window; a
///   recovered sample at or past [`SHRINK_RECOVER`] fires
///   [`ShrinkAction::Restore`] (恢复 5 分钟后还原). Any high or
///   unreadable sample disarms the recovery window (the conservative
///   direction for a protective state: no data never widens the
///   gate).
///
/// Every transition resets both windows; a fresh high episode after a
/// restore shrinks again.
#[derive(Debug, Default)]
pub struct ShrinkDetector {
    /// Whether the gate is currently running shrunk (the episode).
    shrunk: bool,
    /// When the first qualifying sample of the current window landed
    /// (`None` while the window is disarmed).
    armed_at: Option<Instant>,
}

impl ShrinkDetector {
    /// Observes one sample at `now` and answers the transition, if
    /// any.
    pub fn observe(&mut self, now: Instant, sample: Option<f32>) -> ShrinkAction {
        // A window only ever advances on a *readable* qualifying
        // sample: a missing sample (`None`) qualifies for neither
        // phase — it disarms whatever was arming (取不到数据不收缩,
        // and by symmetry no data never widens a protective gate).
        let qualifies = sample.is_some_and(|load| {
            if self.shrunk {
                load <= SHRINK_CPU_THRESHOLD
            } else {
                load > SHRINK_CPU_THRESHOLD
            }
        });
        if !qualifies {
            // Jitter or a missing sample: the window restarts from
            // the next qualifying sample.
            self.armed_at = None;
            return ShrinkAction::None;
        }
        let armed = *self.armed_at.get_or_insert(now);
        let elapsed = now.saturating_duration_since(armed);
        let window = if self.shrunk {
            SHRINK_RECOVER
        } else {
            SHRINK_SUSTAIN
        };
        if elapsed < window {
            return ShrinkAction::None;
        }
        // The window elapsed: flip the phase, reset both windows,
        // fire the action once (the next qualifying sample re-arms
        // the *other* window from scratch).
        self.shrunk = !self.shrunk;
        self.armed_at = None;
        if self.shrunk {
            ShrinkAction::Shrink
        } else {
            ShrinkAction::Restore
        }
    }

    /// Whether the detector currently holds a shrunk episode (the
    /// tray-mark state mirrors this).
    pub fn is_shrunk(&self) -> bool {
        self.shrunk
    }
}

/// The gate's target after one shrink step (TSK-13: 收缩 1，下限 1):
/// `baseline − 1`, never below [`MIN_CONCURRENCY`]. A baseline
/// already at the floor stays put — the episode is marked, nothing
/// further is yielded.
pub fn shrink_target(baseline: u32) -> u32 {
    baseline.saturating_sub(1).max(MIN_CONCURRENCY)
}

// ---------------------------------------------------------------------------
// The tray mark state (the tray_badge composition reads this)
// ---------------------------------------------------------------------------

/// The tray-mark state of the shrink episode: the tooltip's copy is
/// exact for each variant (the review's wording fix — at the floor the
/// episode is real but nothing further is yielded, and the tooltip must
/// not claim a slowdown that did not happen).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkState {
    /// No episode: no mark, no tooltip part.
    #[default]
    Off,
    /// The episode shrank the gate (`baseline − 1`): the tooltip names
    /// the slowdown (`tray.load_shrunk`).
    Shrunk,
    /// The gate was already at the floor (TSK-13 下限 1): the episode is
    /// marked, nothing further was yielded — the tooltip names the
    /// minimum (`tray.load_shrunk_floor`), never a slowdown that did
    /// not happen.
    AtFloor,
}

/// The shrink episode's mark on the tray (T 4.7): `tray_badge`'s one
/// render composes this with the unseen-archives badge — the amber
/// disc bottom-left, the badge bottom-right, the tooltip naming
/// both. Managed by [`start`] (or the wiring) so the render always
/// finds it.
#[derive(Debug, Default)]
pub struct ShrinkMark {
    state: AtomicU8,
}

impl ShrinkMark {
    /// The episode's mark state (the tooltip copy keys off the
    /// variant).
    pub fn state(&self) -> MarkState {
        match self.state.load(Ordering::Acquire) {
            1 => MarkState::Shrunk,
            2 => MarkState::AtFloor,
            _ => MarkState::Off,
        }
    }

    /// Whether the shrink episode currently holds the tray mark
    /// ([`MarkState::Shrunk`] or [`MarkState::AtFloor`]).
    pub fn is_active(&self) -> bool {
        self.state() != MarkState::Off
    }

    fn set(&self, state: MarkState) {
        let raw = match state {
            MarkState::Off => 0,
            MarkState::Shrunk => 1,
            MarkState::AtFloor => 2,
        };
        self.state.store(raw, Ordering::Release);
    }
}

/// Sets the mark from the monitor (or its shutdown); the tray repaint
/// is the caller's, ordered after the state change so an aborted
/// monitor never leaves the mark ahead of the gate.
fn set_mark<R: Runtime>(app: &AppHandle<R>, state: MarkState) {
    if let Some(mark) = app.try_state::<ShrinkMark>() {
        mark.set(state);
    }
}

// ---------------------------------------------------------------------------
// The monitor (the background task behind the scheduler's lifecycle)
// ---------------------------------------------------------------------------

/// The monitor's stop signal: a flag the loop re-checks every wake
/// plus the notify that wakes it at once (a notify issued before the
/// loop parks is caught by the flag on the very next tick — a stop
/// never waits more than one tick).
#[derive(Default)]
struct StopSignal {
    stopped: AtomicBool,
    notify: Notify,
}

impl StopSignal {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// The running monitor's handle: the stop signal plus the task (the
/// stop wakes the loop, which performs its own cleanup and exits —
/// [`stop`] never aborts mid-apply, so no restoration race exists).
pub struct MonitorHandle {
    stop: Arc<StopSignal>,
}

/// Starts the load-shrink monitor on the current tokio runtime (the
/// same contract [`crate::core::scheduler::IdleJudge::start`] carries:
/// callers outside a runtime context enter one first — the
/// scheduler-lifecycle start sites already do).
///
/// The monitor manages its [`ShrinkMark`] if the wiring has not yet.
/// One monitor per scheduler lifetime; the handle belongs in the
/// scheduler slot, [`stop`] ends it.
pub fn start<R: Runtime>(
    app: &AppHandle<R>,
    gate: Arc<ConcurrencyGate>,
    source: Arc<dyn IdleSource>,
) -> MonitorHandle {
    if app.try_state::<ShrinkMark>().is_none() {
        app.manage(ShrinkMark::default());
    }
    let signal = Arc::new(StopSignal::default());
    {
        let app = app.clone();
        let stop = Arc::clone(&signal);
        // Detached by design: a dropped tokio JoinHandle detaches
        // (never aborts — the signal is the stop channel, and the loop
        // owns its own cleanup).
        let _detached = tokio::spawn(async move {
            run(app, gate, source, stop).await;
        });
    }
    MonitorHandle { stop: signal }
}

/// Stops the monitor: wakes its loop; the loop itself restores the
/// gate to the configured limit (if the episode had shrunk it and no
/// user edit superseded), clears the tray mark, and exits. The
/// cleanup therefore runs exactly once, in the task that owns the
/// state — never racing an abort.
///
/// Not awaited (the lifecycle's stop is synchronous): the restoration
/// completes within one tick of wall time.
pub fn stop(handle: MonitorHandle) {
    handle.stop.stop();
}

/// The monitor's loop: sample → decide → apply, until stopped.
async fn run<R: Runtime>(
    app: AppHandle<R>,
    gate: Arc<ConcurrencyGate>,
    source: Arc<dyn IdleSource>,
    stop: Arc<StopSignal>,
) {
    let mut detector = ShrinkDetector::default();
    let mut tick = tokio::time::interval(SHRINK_MONITOR_TICK);
    // A follower of real host state, not a metronome: a missed tick
    // (scheduling pressure) samples immediately, not in a burst.
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.notify.notified() => break,
        }
        if stop.is_stopped() {
            break;
        }
        let now = Instant::now();
        let sample = source.cpu_sample();
        match detector.observe(now, sample) {
            ShrinkAction::None => {}
            ShrinkAction::Shrink => apply_shrink(&app, &gate).await,
            ShrinkAction::Restore => apply_restore(&app, &gate).await,
        }
    }
    // The stop cleanup (a shrunk gate must not outlive its monitor):
    // the gate returns to the configured limit — a no-op when the
    // episode never shrank it or a user edit already superseded the
    // shrink — and the mark clears.
    let configured = read_configured_limit(&app).await;
    set_mark(&app, MarkState::Off);
    if gate.limit() != configured {
        gate.resize(configured);
        tracing::info!(
            effective = configured,
            "the load-shrink monitor stopped: the gate returned to the configured limit (TSK-13 lifecycle)"
        );
    }
    // T 6.2 (FR-MD-02-A3): the mark is painted on the tray icon — a
    // desktop surface; the gate logic above is cross-platform.
    #[cfg(desktop)]
    tray_badge::repaint(&app).await;
}

/// One shrink transition (TSK-13: 收缩 1，下限 1): the mark states the
/// episode first — [`MarkState::Shrunk`] when the gate actually moved,
/// [`MarkState::AtFloor`] when it was already at the floor (the
/// tooltip's copy keys off the difference) — then the gate moves, then
/// the tray repaints: the state-change→effect→render order that keeps
/// every abort point truthful. In-flight runs are untouched by the
/// gate's own resize semantics; new runs queue at the new limit.
async fn apply_shrink<R: Runtime>(app: &AppHandle<R>, gate: &ConcurrencyGate) {
    let baseline = gate.limit();
    let target = shrink_target(baseline);
    set_mark(
        app,
        if target != baseline {
            MarkState::Shrunk
        } else {
            MarkState::AtFloor
        },
    );
    if target != baseline {
        gate.resize(target);
        tracing::info!(
            baseline,
            effective = target,
            "sustained high CPU load: the run gate shrank by one (TSK-13; in-flight runs untouched, new runs queue)"
        );
    } else {
        tracing::info!(
            effective = target,
            "sustained high CPU load with the gate already at the floor (TSK-13 下限 1; the episode is marked, nothing further to yield)"
        );
    }
    #[cfg(desktop)]
    tray_badge::repaint(app).await;
}

/// One restore transition (TSK-13: 恢复 5 分钟后还原): the configured
/// limit is **re-read at this instant** (a user edit during the
/// episode wins — restoring a remembered pre-episode value would undo
/// it), the mark clears, the gate returns.
async fn apply_restore<R: Runtime>(app: &AppHandle<R>, gate: &ConcurrencyGate) {
    let configured = read_configured_limit(app).await;
    set_mark(app, MarkState::Off);
    if gate.limit() != configured {
        gate.resize(configured);
        tracing::info!(
            effective = configured,
            "the load recovered for five minutes: the run gate is restored (TSK-13)"
        );
    }
    #[cfg(desktop)]
    tray_badge::repaint(app).await;
}

/// The user's configured gate limit, re-read from the persisted
/// `download.concurrency` row through the blocking pool (never on an
/// async worker): a missing or damaged row (or a missing store — a
/// harness that manages none) keeps the engine's documented default,
/// the same tolerance every settings reader here applies.
async fn read_configured_limit<R: Runtime>(app: &AppHandle<R>) -> u32 {
    let app = app.clone();
    let persisted = tauri::async_runtime::spawn_blocking(move || {
        let store = app.try_state::<SettingsStore>()?;
        persisted_limit(&store)
    })
    .await
    .unwrap_or(None);
    persisted.unwrap_or(DEFAULT_CONCURRENCY)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- the threshold (TSK-13's 60%) -----------------------------------

    /// The high threshold is the spec's strictly-above 60%: 0.60
    /// itself is recovered, 0.6001 is high, a missing sample never is.
    #[test]
    fn the_threshold_is_strictly_above_sixty_percent() {
        assert!(!is_high_load(Some(0.0)));
        assert!(!is_high_load(Some(0.59)));
        assert!(!is_high_load(Some(SHRINK_CPU_THRESHOLD)));
        assert!(is_high_load(Some(0.600_001)));
        assert!(is_high_load(Some(1.0)));
        assert!(!is_high_load(None));
    }

    // -- the detector (FR-SC-08-A1/A2's pure core) ----------------------

    /// A high-load episode shrinks exactly at the sustain window's
    /// elapse — 59 seconds of high load do not, the 60th second does
    /// — and the shrink fires exactly once per episode (a sustained
    /// hour past the elapse is one episode, one shrink: TSK-13's
    /// 收缩 1, not one-per-minute).
    #[test]
    fn high_load_shrinks_once_at_exactly_one_minute() {
        let mut detector = ShrinkDetector::default();
        let start = Instant::now();

        // 59 consecutive high seconds: arming only.
        for second in 0..59 {
            let action = detector.observe(start + Duration::from_secs(second), Some(0.9));
            assert_eq!(action, ShrinkAction::None, "second {second}");
        }
        // The 60th consecutive high second (60s since the arm at
        // second 0): the shrink.
        assert_eq!(
            detector.observe(start + Duration::from_secs(60), Some(0.9)),
            ShrinkAction::Shrink
        );
        assert!(detector.is_shrunk());

        // The episode stays shrunk — however long the high load
        // persists, no second shrink (one episode, one step).
        for second in 61..600 {
            let action = detector.observe(start + Duration::from_secs(second), Some(0.9));
            assert_eq!(action, ShrinkAction::None, "second {second}");
        }
        assert!(detector.is_shrunk());
    }

    /// Jitter never shrinks (抖动不收缩): high and low samples flapping
    /// keep disarming the window — ten minutes of flapping never
    /// reaches a sustained minute.
    #[test]
    fn flapping_load_never_shrinks() {
        let mut detector = ShrinkDetector::default();
        let start = Instant::now();
        for second in 0..600u64 {
            let sample = if second % 2 == 0 {
                Some(0.9)
            } else {
                Some(0.2)
            };
            assert_eq!(
                detector.observe(start + Duration::from_secs(second), sample),
                ShrinkAction::None,
                "second {second}"
            );
        }
        assert!(!detector.is_shrunk());
    }

    /// A missing sample never arms nor sustains a window (取不到数据
    /// 不收缩): an all-None stream never shrinks, and a None sample
    /// resets an arming high window.
    #[test]
    fn missing_samples_never_shrink() {
        let mut detector = ShrinkDetector::default();
        let start = Instant::now();
        for second in 0..600u64 {
            assert_eq!(
                detector.observe(start + Duration::from_secs(second), None),
                ShrinkAction::None
            );
        }
        assert!(!detector.is_shrunk());

        // 59 high seconds, then one missing sample disarms: the
        // next high minute starts from scratch.
        for second in 0..59 {
            detector.observe(start + Duration::from_secs(second), Some(0.9));
        }
        detector.observe(start + Duration::from_secs(59), None);
        assert_eq!(
            detector.observe(start + Duration::from_secs(60), Some(0.9)),
            ShrinkAction::None,
            "the None reset the window; the 60th second is the first high one again"
        );
        for second in 61..119 {
            detector.observe(start + Duration::from_secs(second), Some(0.9));
        }
        assert_eq!(
            detector.observe(start + Duration::from_secs(120), Some(0.9)),
            ShrinkAction::Shrink
        );
    }

    /// The recovery window restores at exactly five minutes of
    /// recovered load, jitter on the way never does, and the
    /// restored state re-arms for a fresh episode.
    #[test]
    fn recovery_restores_at_exactly_five_minutes_and_re_arms() {
        let mut detector = ShrinkDetector::default();
        let start = Instant::now();

        // Enter the shrunk phase.
        for second in 0..=60 {
            detector.observe(start + Duration::from_secs(second), Some(0.9));
        }
        assert!(detector.is_shrunk());

        // 4:59 of recovered load: arming only.
        for second in 61..360 {
            detector.observe(start + Duration::from_secs(second), Some(0.5));
        }
        // A high excursion resets the recovery window: the load
        // recovered for 5 minutes **continuously** or not at all.
        detector.observe(start + Duration::from_secs(360), Some(0.9));
        // Re-armed at 361: the restore lands at exactly 361 + 300.
        for second in 361..661 {
            detector.observe(start + Duration::from_secs(second), Some(0.5));
        }
        assert_eq!(
            detector.observe(start + Duration::from_secs(661), Some(0.5)),
            ShrinkAction::Restore
        );
        assert!(!detector.is_shrunk());

        // A fresh high episode shrinks again (the episode machine
        // re-arms from Normal).
        for second in 661..720 {
            detector.observe(start + Duration::from_secs(second), Some(0.9));
        }
        assert_eq!(
            detector.observe(start + Duration::from_secs(721), Some(0.9)),
            ShrinkAction::Shrink
        );
    }

    /// While shrunk, a missing sample never restores either — the
    /// conservative direction for a protective state (no data never
    /// widens the gate; the recovery needs five continuous readable
    /// recovered minutes).
    #[test]
    fn missing_samples_never_restore_a_shrunk_gate() {
        let mut detector = ShrinkDetector::default();
        let start = Instant::now();
        for second in 0..=60 {
            detector.observe(start + Duration::from_secs(second), Some(0.9));
        }
        assert!(detector.is_shrunk());
        for second in 61..700 {
            assert_eq!(
                detector.observe(start + Duration::from_secs(second), None),
                ShrinkAction::None
            );
        }
        assert!(detector.is_shrunk());
    }

    // -- the gate target (下限 1) ---------------------------------------

    /// The shrink step table: every legal baseline loses exactly one
    /// slot, the floor stays put (TSK-13: 每次收缩 1，下限 1).
    #[test]
    fn the_shrink_step_table() {
        assert_eq!(shrink_target(8), 7);
        assert_eq!(shrink_target(5), 4);
        assert_eq!(shrink_target(3), 2);
        assert_eq!(shrink_target(2), 1);
        assert_eq!(shrink_target(1), 1, "the floor");
    }

    // -- the monitor end to end (the paused clock drives the loop) ------

    /// A scripted point-sample source: the queue of samples the loop
    /// pops one per tick (sticky at the last when the script runs
    /// out, so a phase stays held without restating it).
    struct ScriptedLoad {
        steps: std::sync::Mutex<Vec<Option<f32>>>,
        cursor: std::sync::atomic::AtomicUsize,
    }

    impl ScriptedLoad {
        fn new(steps: Vec<Option<f32>>) -> Arc<Self> {
            Arc::new(Self {
                steps: std::sync::Mutex::new(steps),
                cursor: std::sync::atomic::AtomicUsize::new(0),
            })
        }

        fn replace(&self, steps: Vec<Option<f32>>) {
            self.cursor.store(0, Ordering::Release);
            *self.steps.lock().expect("steps lock") = steps;
        }
    }

    impl IdleSource for ScriptedLoad {
        fn input_silence(&self) -> Option<Duration> {
            None
        }

        fn recent_cpu_load(&self) -> Option<f32> {
            None
        }

        fn cpu_sample(&self) -> Option<f32> {
            let steps = self.steps.lock().expect("steps lock");
            let index = self
                .cursor
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                    Some((current + 1).min(steps.len().saturating_sub(1)))
                })
                .unwrap_or(0);
            steps[index.min(steps.len().saturating_sub(1))]
        }
    }

    /// The mark state of a started monitor's app.
    fn mark_state<R: Runtime>(app: &AppHandle<R>) -> Option<MarkState> {
        app.try_state::<ShrinkMark>().map(|mark| mark.state())
    }

    /// Polls until the condition holds, bounded by real time (the
    /// paused clock's timers auto-advance, so the bound must be a
    /// wall-clock deadline, not a tokio timeout).
    async fn soon(what: &str, condition: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "{what} never landed (real-time bound)"
            );
            tokio::task::yield_now().await;
        }
    }

    /// A mock app with the monitor's collaborators: an in-memory
    /// settings store carrying the configured limit, the mark state,
    /// and no tray (the render degrades — the mock app has no tray
    /// icon; the mark flag and the gate are the observable half, the
    /// pixel paint is pinned by the tray_badge suite).
    fn monitor_app(
        configured: Option<u32>,
    ) -> (tauri::App<tauri::test::MockRuntime>, Arc<ConcurrencyGate>) {
        let app = tauri::test::mock_app();
        let store = SettingsStore::open_in_memory().expect("in-memory settings");
        if let Some(limit) = configured {
            store
                .set_i64(
                    crate::core::acquisition::throttle::CONCURRENCY_SETTING_KEY,
                    i64::from(limit),
                )
                .expect("the configured limit writes");
        }
        app.manage(store);
        let gate = Arc::new(ConcurrencyGate::new(
            configured.unwrap_or(DEFAULT_CONCURRENCY),
        ));
        (app, gate)
    }

    /// FR-SC-08-A1 (模拟时钟): one minute of sustained high load
    /// shrinks the gate by exactly one — the in-flight supplement: a
    /// held permit (a running Run) keeps running, and a new acquire
    /// (a new Run entering the gate) parks at the new limit.
    #[tokio::test(start_paused = true)]
    async fn fr_sc_08_a1_one_minute_of_high_load_shrinks_the_gate_by_one() {
        let (app, gate) = monitor_app(Some(3));
        // Two in-flight runs hold two of the three slots.
        let first = gate.acquire().await;
        let second = gate.acquire().await;
        let source = ScriptedLoad::new(vec![Some(0.9)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        // Sustained high load: the loop's ticks ride the paused
        // clock, so a minute elapses in the test's instant.
        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        soon("the shrink", || gate.limit() == 2).await;
        assert_eq!(mark_state(app.handle()), Some(MarkState::Shrunk));

        // The in-flight permits survive the shrink (不中断已运行 Run).
        drop(first);
        drop(second);

        // The shrunk gate bounds new entries at the new limit: two
        // newcomers fill the two slots, a third concurrent acquire
        // (a new Run entering the gate) parks.
        let newcomer_a = gate.acquire().await;
        let newcomer_b = gate.acquire().await;
        let mut parked = Box::pin(gate.acquire());
        let leaked = tokio::time::timeout(Duration::from_millis(50), &mut parked)
            .await
            .is_ok();
        assert!(
            !leaked,
            "the shrunk gate parks the third new run (limit 2, two admitted)"
        );
        drop(parked);
        drop(newcomer_a);
        drop(newcomer_b);

        stop(handle);
    }

    /// FR-SC-08-A2 (模拟时钟): five minutes of recovered load restore
    /// the gate to the configured limit — and the configured value
    /// is **re-read** at the restore: a user edit during the episode
    /// wins over any remembered pre-episode snapshot.
    #[tokio::test(start_paused = true)]
    async fn fr_sc_08_a2_recovery_restores_the_gate_to_the_configured_limit() {
        let (app, gate) = monitor_app(Some(3));
        let source = ScriptedLoad::new(vec![Some(0.9)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        // Shrink first.
        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        soon("the shrink", || gate.limit() == 2).await;

        // The user raises the limit during the episode: the settings
        // command's order is persist-then-resize, so the store and
        // the live gate both move to 5.
        {
            let store = app.state::<SettingsStore>();
            store
                .set_i64(
                    crate::core::acquisition::throttle::CONCURRENCY_SETTING_KEY,
                    5,
                )
                .expect("the user edit writes");
        }
        gate.resize(5);

        // The load recovers: the restore goes to the **persisted**
        // value (5 — the user's edit), never back to a remembered 3.
        // The gate already sits at 5 (the user's resize), so the
        // observable half of the restore is the episode's mark
        // clearing.
        source.replace(vec![Some(0.5)]);
        tokio::time::sleep(SHRINK_RECOVER + Duration::from_secs(5)).await;
        soon("the restore (the episode ends)", || {
            mark_state(app.handle()) == Some(MarkState::Off)
        })
        .await;
        assert_eq!(gate.limit(), 5);

        stop(handle);
    }

    /// The floor (TSK-13: 下限 1): a configured limit of 1 stays 1
    /// through a sustained-high episode — the episode is marked, the
    /// gate never reaches 0.
    #[tokio::test(start_paused = true)]
    async fn the_floor_holds_at_one() {
        let (app, gate) = monitor_app(Some(1));
        let source = ScriptedLoad::new(vec![Some(0.9)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        // No resize ever lands (the shrink target equals the
        // baseline), but the episode marks the tray.
        soon("the mark", || {
            mark_state(app.handle()) == Some(MarkState::AtFloor)
        })
        .await;
        assert_eq!(gate.limit(), 1, "the floor holds");

        // And the episode still ends on recovery.
        source.replace(vec![Some(0.5)]);
        tokio::time::sleep(SHRINK_RECOVER + Duration::from_secs(5)).await;
        soon("the episode ends", || {
            mark_state(app.handle()) == Some(MarkState::Off)
        })
        .await;

        stop(handle);
    }

    /// The T 4.6 cross-task rule: a source that answers nothing (no
    /// sampler running — unactivated, or the read failing) never
    /// shrinks and never disturbs the loop — and when the data comes
    /// back, the shrink logic takes effect on its own (the monitor
    /// survived the empty stream; it never needed a restart).
    #[tokio::test(start_paused = true)]
    async fn a_source_without_samples_never_shrinks_until_data_returns() {
        let (app, gate) = monitor_app(Some(3));
        let source = ScriptedLoad::new(vec![None]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        tokio::time::sleep(SHRINK_SUSTAIN * 10).await;
        assert_eq!(gate.limit(), 3, "ten minutes of no data: no shrink");
        assert_eq!(mark_state(app.handle()), Some(MarkState::Off));

        // The data returns: the monitor is still alive — it shrinks on
        // the first real minute of high load it ever sees.
        source.replace(vec![Some(0.9)]);
        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        soon("the shrink after the data returned", || {
            gate.limit() == 2 && mark_state(app.handle()) == Some(MarkState::Shrunk)
        })
        .await;

        stop(handle);
    }

    /// A missing settings store degrades to the engine's documented
    /// default instead of failing the restore (the harness that
    /// manages no store — the same tolerance every settings reader
    /// applies).
    #[tokio::test(start_paused = true)]
    async fn a_missing_settings_store_degrades_to_the_default() {
        let app = tauri::test::mock_app();
        let gate = Arc::new(ConcurrencyGate::new(DEFAULT_CONCURRENCY));
        let source = ScriptedLoad::new(vec![Some(0.9)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        soon("the shrink", || gate.limit() == 2).await;

        source.replace(vec![Some(0.5)]);
        tokio::time::sleep(SHRINK_RECOVER + Duration::from_secs(5)).await;
        soon("the restore", || gate.limit() == DEFAULT_CONCURRENCY).await;

        stop(handle);
    }

    /// The stop half of the lifecycle: stopping the monitor restores
    /// a shrunk gate to the configured limit and clears the mark
    /// (a shrunk gate must not outlive its monitor); stopping an
    /// unshrunk monitor moves nothing.
    #[tokio::test(start_paused = true)]
    async fn stopping_the_monitor_restores_a_shrunk_gate() {
        let (app, gate) = monitor_app(Some(3));
        let source = ScriptedLoad::new(vec![Some(0.9)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        // Shrink, then stop mid-episode (the load is still high).
        tokio::time::sleep(SHRINK_SUSTAIN + Duration::from_secs(5)).await;
        soon("the shrink", || gate.limit() == 2).await;
        assert_eq!(mark_state(app.handle()), Some(MarkState::Shrunk));

        stop(handle);
        soon("the restore on stop", || {
            gate.limit() == 3 && mark_state(app.handle()) == Some(MarkState::Off)
        })
        .await;
    }

    /// Stopping an unshrunk monitor is a quiet no-op for the gate.
    #[tokio::test(start_paused = true)]
    async fn stopping_an_unshrunk_monitor_moves_nothing() {
        let (app, gate) = monitor_app(Some(3));
        let source = ScriptedLoad::new(vec![Some(0.5)]);
        let handle = start(
            app.handle(),
            Arc::clone(&gate),
            Arc::clone(&source) as Arc<dyn IdleSource>,
        );

        tokio::time::sleep(Duration::from_secs(30)).await;
        assert_eq!(gate.limit(), 3);
        stop(handle);
        soon("the stopped monitor settles", || {
            gate.limit() == 3 && mark_state(app.handle()) == Some(MarkState::Off)
        })
        .await;
    }
}
