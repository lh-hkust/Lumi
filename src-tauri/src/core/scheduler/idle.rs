//! The idle judgment (T 3.7 / FR-SC-03 / TSK-08): when the host counts
//! as idle, from two injectable signals.
//!
//! # The layering (为什么先抽象)
//!
//! TSK-08's judgment needs two host signals — 无键鼠输入 ≥15 分钟 and
//! 近 5 分钟 CPU 平均 <30% — and the phase package's red line makes
//! the **source** injectable before any implementation: the
//! scheduling suites run on the paused clock with fake sources, the
//! judgment logic is the real deliverable, the samplers are an
//! environment dependency. So this module is three pieces:
//!
//! 1. [`IdleSource`] — the injectable data source: "how long since
//!    the last key/mouse input" (as a *duration*, not a timestamp —
//!    see the trait docs for why) and "the recent-window average CPU
//!    load". The production source is [`OsIdleSource`]; the suites
//!    script a fake.
//! 2. [`idle_verdict`] — the pure decision over one sample of the two
//!    signals. Both thresholds live here as named constants (集中可调,
//!    the phase risk note's ask). Truth-table tested.
//! 3. [`IdleJudge`] — the background task (1s cadence) that samples
//!    the source, applies the pure verdict, and keeps a **cached**
//!    verdict. The judge implements [`IdlePredicate`]: the scheduler
//!    reads the cache on its wake path (cheap — the T 3.6 contract
//!    for the predicate slot), never a live measurement. TSK-09's
//!    "an idle run keeps running when the window exits" is structural
//!    here exactly as it was for T 3.6: the predicate gates *starts*
//!    only, the scheduler never aborts a started run.
//!
//! # The production sampler's precision boundaries (调研落位)
//!
//! **Key/mouse input — Windows: `GetLastInputInfo` (user32), raw FFI.**
//! The OS itself tracks the last system-wide keyboard/mouse event
//! (same tick base as `GetTickCount`), so the signal is global (input
//! in *any* application counts), exact to the tick (~ms), and free.
//! The delta is the 32-bit modular read ([`tick_silence_ms`]):
//! wrap-safe at the tick counter's 49.7-day boundary, exact for every
//! silence below it (see that function's docs for the wrap analysis
//! and the accepted boundary beyond it).
//! Alternatives considered and rejected:
//!   * *Tauri window events* (focus/move/close) — only see input
//!     while an app window is involved; a user typing in another app
//!     would read as "idle" (precision: foreground-app-only). Fine as
//!     an approximation, strictly worse than the OS counter.
//!   * *A global-hook crate (`rdev`/`enigo` family)* — not present in
//!     the offline registry cache (T 3.7's dependency constraint), and
//!     a low-level keyboard hook on every event is heavier than
//!     reading one counter.
//!
//! **Key/mouse input — non-Windows:** [`IdleSource::input_silence`]
//! answers `None` (a documented placeholder pending a lead decision
//! on the cross-platform crate). The verdict treats `None` as
//! *not idle* — the conservative direction: without visibility into
//! the user's input, the app does not start background idle runs
//! (静默无干扰 over eagerness). An `Idle` task simply never fires on
//! those platforms until a real source lands.
//!
//! **CPU — `sysinfo` crate (`System::refresh_cpu_usage`)**, sampled
//! when the judge polls (1s cadence — above sysinfo's
//! `MINIMUM_CPU_UPDATE_INTERVAL`, so the usage deltas are meaningful)
//! and averaged over the trailing [`IDLE_CPU_WINDOW`] (5 minutes)
//! kept in [`CpuWindow`]. Precision: the average covers at most 5
//! minutes of 1s samples (the window slides at the judge's cadence);
//! a judge that stops sampling holds the last window (stale, never
//! refreshed — the verdict freezes, it does not decay to idle).
//!
//! **One shared sampler, every consumer (T 4.7)**: the shrink monitor
//! (TSK-13, `app/load_shrink.rs`) polls the **same** production
//! source for its point samples ([`IdleSource::cpu_sample`]) — one
//! sysinfo `System`, one sampling stack, never a second one. Sharing
//! needs a sampling discipline the source did not need as the judge's
//! only reader: a second 1s poller coalescing on the judge's tick
//! would refresh twice within sysinfo's
//! [`MINIMUM_CPU_UPDATE_INTERVAL`], and a zero-delta refresh is bogus
//! on every platform — Linux's `/proc/stat` delta divides by ~0
//! while Windows' PDH answers an invalid formatted value that the
//! wrapper records as 0% idle = a false 100% reading (a spurious
//! sustained-high CPU would shrink the gate for nothing). So every
//! CPU read goes through the guarded [`CpuSampler`]: a read inside
//! the guard answers the last computed sample (a duplicate of the
//! other reader's measurement — a valid recent estimate), and only a
//! read past the guard refreshes the counters.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave tick_silence_ms: the Windows input-sampler's diagnostic lane; the non-Windows idle input is the documented placeholder (the same caliber the power source keeps).
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sysinfo::System;
use tokio::time::MissedTickBehavior;

use super::IdlePredicate;

// ---------------------------------------------------------------------------
// Thresholds (TSK-08, 集中可调)
// ---------------------------------------------------------------------------

/// TSK-08's first condition: no keyboard/mouse input for at least
/// this long (15 minutes).
pub const IDLE_INPUT_AFTER: Duration = Duration::from_secs(15 * 60);

/// TSK-08's second condition: the recent-window average CPU load must
/// stay **strictly below** this fraction (30%). A reading of exactly
/// 0.30 does not count as idle (两条件都满足才进入).
pub const IDLE_CPU_MAX_LOAD: f32 = 0.30;

/// The CPU averaging window: 近 5 分钟.
pub const IDLE_CPU_WINDOW: Duration = Duration::from_secs(5 * 60);

/// The judge's sampling cadence: the background task polls the source
/// once per second, refreshing the cached verdict (the phase
/// package's 1s 轮询).
pub const IDLE_JUDGE_TICK: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// The injectable source (采样源可注入 — the red line's abstraction first)
// ---------------------------------------------------------------------------

/// The two host signals TSK-08 judges over, as an injectable source.
///
/// Reads are synchronous and may be called from the judge's tick only
/// (the production CPU read is a sysinfo refresh — milliseconds, fine
/// once a second, never on the scheduler's wake path).
///
/// * [`input_silence`](Self::input_silence) reports **a duration**
///   ("how long since the last key/mouse input"), not a timestamp:
///   the production source derives it from the OS's input tick
///   counter directly (monotonic), and the duration form keeps the
///   whole judgment clock-free — the paused-clock suites script it
///   without a wall-clock dependency.
/// * `None` means "the signal is not measurable on this platform /
///   right now" and always judges **not idle** (the conservative
///   direction — see the module docs' non-Windows placeholder note).
///
/// T 4.7 adds a third read for the second consumer of the same
/// production source: [`cpu_sample`](Self::cpu_sample), the TSK-13
/// load-shrink monitor's point sample. It rides the same trait (and
/// the same guarded sampler) so reuse stays reuse — one source, one
/// sampling stack, two readers.
pub trait IdleSource: Send + Sync {
    /// How long since the last system-wide keyboard or mouse input
    /// (`None` when the platform cannot measure it).
    fn input_silence(&self) -> Option<Duration>;

    /// The average CPU load (0.0–1.0) over the recent
    /// [`IDLE_CPU_WINDOW`] (`None` until at least one sample exists).
    fn recent_cpu_load(&self) -> Option<f32>;

    /// The latest **point** CPU sample (0.0–1.0): the interval delta
    /// the shared sampler just measured — the TSK-13 load-shrink
    /// monitor's signal, distinct from [`recent_cpu_load`]'s
    /// 5-minute mean (a sustained-high judgment cannot ride an
    /// average that outlives it). `None` means "not measurable right
    /// now" and never shrinks the gate (取不到数据不收缩 — the same
    /// conservative direction the idle verdict takes).
    ///
    /// Default `None`: a source that cannot measure point samples
    /// simply never triggers a shrink (a scripted idle test source
    /// needs no opinion about TSK-13).
    fn cpu_sample(&self) -> Option<f32> {
        None
    }
}

// ---------------------------------------------------------------------------
// The pure verdict (truth-table testable)
// ---------------------------------------------------------------------------

/// TSK-08's judgment over one reading of the two signals:
/// **idle ⟺ input silent for ≥ [`IDLE_INPUT_AFTER`] AND CPU average
/// < [`IDLE_CPU_MAX_LOAD`]** — both conditions must hold to enter,
/// either breaking exits; an unreadable signal (`None`) breaks its
/// condition (never idle on partial information).
///
/// Boundary readings: exactly 15 minutes of silence *is* idle (the
/// rule says ≥); a load of exactly 0.30 is *not* (the rule says <).
pub fn idle_verdict(input_silence: Option<Duration>, cpu_load: Option<f32>) -> bool {
    let input_idle = input_silence.is_some_and(|silence| silence >= IDLE_INPUT_AFTER);
    let cpu_idle = cpu_load.is_some_and(|load| load < IDLE_CPU_MAX_LOAD);
    input_idle && cpu_idle
}

// ---------------------------------------------------------------------------
// The judge (the background task behind the IdlePredicate slot)
// ---------------------------------------------------------------------------

/// The cached-verdict judge: a background task samples the source at
/// [`IDLE_JUDGE_TICK`] and stores [`idle_verdict`]'s answer; the
/// [`IdlePredicate`] impl reads the cache.
///
/// The cache starts **not idle** (conservative cold start: until the
/// first tick lands, the judge does not green-light idle runs). A
/// signal flip propagates within one judge tick (1s in the live app);
/// the scheduler's own poll cadence then observes the flipped
/// predicate — TSK-09's "键鼠输入立即阻止新 Run" is therefore bounded
/// by one judge tick plus one scheduler poll (≈2s with the default
/// 1s ticks).
#[derive(Debug)]
pub struct IdleJudge {
    verdict: AtomicBool,
}

impl IdleJudge {
    /// Spawns the sampling task on the current tokio runtime and
    /// returns the judge. Callers outside a runtime context (the app
    /// wiring's setup callback runs on the main thread) must enter
    /// one first — e.g. inside `tauri::async_runtime::block_on`.
    pub fn start(source: Arc<dyn IdleSource>) -> Arc<Self> {
        let judge = Arc::new(Self {
            verdict: AtomicBool::new(false),
        });
        let sampler = Arc::clone(&judge);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(IDLE_JUDGE_TICK);
            // The judge is a follower of real host state, not a
            // metronome: a missed tick (scheduling pressure) should
            // sample immediately, not burst.
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let verdict = idle_verdict(source.input_silence(), source.recent_cpu_load());
                let previous = sampler.verdict.swap(verdict, Ordering::Release);
                if previous != verdict {
                    tracing::debug!(
                        idle = verdict,
                        "the idle window flipped (TSK-08: both conditions hold to enter, either breaks to exit)"
                    );
                }
            }
        });
        judge
    }

    /// The current cached verdict (test seam; production readers go
    /// through the `IdlePredicate` impl).
    pub fn verdict(&self) -> bool {
        self.verdict.load(Ordering::Acquire)
    }
}

impl IdlePredicate for IdleJudge {
    fn is_idle(&self) -> bool {
        self.verdict()
    }
}

// ---------------------------------------------------------------------------
// The production source (Windows input FFI + sysinfo CPU)
// ---------------------------------------------------------------------------

/// The production [`IdleSource`]: system-wide input silence via
/// `GetLastInputInfo` (Windows only, raw FFI — zero dependencies) and
/// CPU load via sysinfo averaged over [`IDLE_CPU_WINDOW`].
///
/// CPU sampling happens on read (the judge's 1s tick and the shrink
/// monitor's are the only readers): every read goes through the
/// guarded [`CpuSampler`] — one shared sysinfo `System` — so the two
/// 1s consumers coalesce safely (a read inside sysinfo's
/// [`MINIMUM_CPU_UPDATE_INTERVAL`] answers the last computed sample
/// instead of refreshing a zero-delta bogus reading; see the sampler's
/// docs). [`recent_cpu_load`](IdleSource::recent_cpu_load) pushes its
/// guarded sample into the window and answers the mean;
/// [`cpu_sample`](IdleSource::cpu_sample) answers the guarded sample
/// alone (the point reading, no window — the shrink monitor's signal).
///
/// The first read after construction only primes the counters and
/// answers `None` (sysinfo's usage is a between-refreshes delta; the
/// very first refresh has no meaningful baseline — the judge stays
/// not-idle until the second tick, harmless next to the 15-minute
/// input condition, and the shrink monitor simply has no sample yet).
#[derive(Debug)]
pub struct OsIdleSource {
    /// The guarded sysinfo sampler; guarded because the reads happen
    /// on the judge's and the monitor's tasks while `&self` is shared.
    sampler: Mutex<CpuSampler>,
    /// The trailing CPU samples (timestamps on the std monotonic
    /// clock — production-side real time; the suites script
    /// [`IdleSource`] instead of this source).
    window: Mutex<CpuWindow>,
}

impl OsIdleSource {
    /// Assembles the source (cheap — sysinfo's CPU list fills on the
    /// first refresh, not here).
    pub fn new() -> Self {
        Self {
            sampler: Mutex::new(CpuSampler::default()),
            window: Mutex::new(CpuWindow::new(IDLE_CPU_WINDOW)),
        }
    }
}

impl Default for OsIdleSource {
    fn default() -> Self {
        Self::new()
    }
}

impl IdleSource for OsIdleSource {
    fn input_silence(&self) -> Option<Duration> {
        windows_input::input_silence()
    }

    fn recent_cpu_load(&self) -> Option<f32> {
        let sample = self.sampler.lock().ok()?.sample()?;
        let now = std::time::Instant::now();
        let mut window = self.window.lock().ok()?;
        window.push(now, sample);
        window.mean()
    }

    fn cpu_sample(&self) -> Option<f32> {
        self.sampler.lock().ok()?.sample()
    }
}

/// The shared sysinfo CPU sampler behind every production CPU read —
/// the sampling discipline that makes a second consumer safe (T 4.7).
///
/// A CPU usage reading is a **delta** between two counter refreshes,
/// so *whoever* refreshes slices the interval for every later reader:
/// a refresh inside sysinfo's
/// [`MINIMUM_CPU_UPDATE_INTERVAL`](sysinfo::MINIMUM_CPU_UPDATE_INTERVAL)
/// of the previous one measures a near-zero interval, which is bogus
/// on every platform (Linux: `/proc/stat` deltas over ~0 elapsed;
/// Windows: PDH answers an invalid formatted value that the wrapper
/// records as 0% idle — a false 100% reading, the exact false
/// sustained-high a shrink monitor must never trust). The guard:
/// a read inside the interval answers the **last computed sample**
/// (a duplicate of the other reader's measurement — a valid recent
/// estimate), and only a read past it refreshes the counters. The
/// first read primes only (no baseline yet → `None`).
#[derive(Debug, Default)]
struct CpuSampler {
    /// The sysinfo counters (the CPU list fills on the first refresh).
    system: System,
    /// When the counters last refreshed (guard anchor; `None` until
    /// the priming read).
    last_refresh: Option<std::time::Instant>,
    /// The sample the last refresh computed (`None` while primed-only
    /// — no valid baseline has been measured yet).
    last_sample: Option<f32>,
}

impl CpuSampler {
    /// One guarded read: the last computed sample inside the guard
    /// window, a fresh measurement past it, `None` until primed.
    fn sample(&mut self) -> Option<f32> {
        if self.last_refresh.is_none() {
            // The priming refresh: a usage reading is a delta that
            // needs two refreshes, so the first computed value is
            // garbage on every platform (Linux's `/proc/stat` answers
            // 0% with no baseline; Windows' PDH answers an invalid
            // pair that the wrapper records as a false 100%) — the
            // first refresh primes the counters only.
            self.system.refresh_cpu_usage();
            self.last_refresh = Some(std::time::Instant::now());
            return None;
        }
        if let Some(last) = self.last_refresh {
            if last.elapsed() < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL {
                return self.last_sample;
            }
        }
        self.system.refresh_cpu_usage();
        self.last_refresh = Some(std::time::Instant::now());
        let usage = self.system.global_cpu_usage() / 100.0;
        self.last_sample = Some(usage);
        self.last_sample
    }
}

/// A trailing window of (timestamp, load) samples: the average load
/// over the last `window` span, evicting older samples on every push.
///
/// Pure bookkeeping (timestamps are caller-supplied) so the eviction
/// and average are unit-testable without waiting real minutes.
#[derive(Debug)]
struct CpuWindow {
    span: Duration,
    samples: VecDeque<(std::time::Instant, f32)>,
}

impl CpuWindow {
    fn new(span: Duration) -> Self {
        Self {
            span,
            samples: VecDeque::new(),
        }
    }

    /// Records one sample and evicts everything older than `span`.
    fn push(&mut self, at: std::time::Instant, load: f32) {
        self.samples.push_back((at, load));
        let cutoff = at.checked_sub(self.span);
        if let Some(cutoff) = cutoff {
            self.samples.retain(|(stamp, _)| *stamp >= cutoff);
        }
    }

    /// The mean load over the retained samples (`None` when empty).
    fn mean(&self) -> Option<f32> {
        if self.samples.is_empty() {
            return None;
        }
        let sum: f32 = self.samples.iter().map(|(_, load)| load).sum();
        Some(sum / self.samples.len() as f32)
    }
}

/// The input-silence delta over `GetTickCount`'s **32-bit** tick
/// base (the wrap-safe heart of [`windows_input`]'s Windows read).
///
/// `dwTime` is the low 32 bits of the true last-input tick and the
/// caller passes the **64-bit** current tick, so a plain
/// `now64 - dwTime` is wrong twice: below 49.7 days of uptime the
/// subtraction never fails (the underflow guard is dead code), and
/// past 49.7 days it *always* succeeds with a zero-extended `dwTime`
/// and answers a giant fake silence — the input condition would read
/// satisfied forever, and only the CPU gate would stand between a
/// typing user and an idle run.
///
/// The 32-bit modular difference `now32.wrapping_sub(dwTime)` is the
/// true silence whenever the true silence is below 2^32 ms (49.7
/// days) — wrap-safe by construction, exact for every silence the
/// 15-minute judgment could care about. Beyond 49.7 days of true
/// silence the modular read may under-report (a machine untouched
/// for 49.7+ days while the app runs); that is far past any
/// threshold this module gates on and is accepted as the documented
/// precision boundary.
pub(crate) fn tick_silence_ms(now_tick: u64, last_input_tick: u32) -> u64 {
    u64::from((now_tick as u32).wrapping_sub(last_input_tick))
}

/// The Windows input counter: `GetLastInputInfo` (user32) over the
/// `GetTickCount64` (kernel32) base — both plain FFI, no crates.
///
/// On non-Windows targets the signal is unavailable (the module
/// docs' placeholder note): the answer is `None`, the verdict's
/// conservative direction, and an `Idle` task never fires there
/// until a real source lands.
#[cfg(windows)]
mod windows_input {
    use std::time::Duration;

    use super::tick_silence_ms;

    /// The `LASTINPUTINFO` ABI shape (winuser.h).
    #[repr(C)]
    #[derive(Debug, Default)]
    struct LastInputInfo {
        cb_size: u32,
        /// The tick count (ms, the `GetTickCount` base) of the last
        /// system-wide keyboard or mouse input.
        tick: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }

    /// The silence since the last system-wide input, or `None` when
    /// the call fails (treated as unreadable, never as "infinite
    /// silence"). The delta runs through [`tick_silence_ms`] (the
    /// 32-bit modular read — see its docs for the wrap analysis).
    pub fn input_silence() -> Option<Duration> {
        let mut info = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            tick: 0,
        };
        // SAFETY: the pointer is valid for the call's duration and
        // the struct is the documented ABI shape; the return value is
        // checked.
        let ok = unsafe { GetLastInputInfo(&mut info) };
        if ok == 0 {
            return None;
        }
        // SAFETY: `GetTickCount64` takes no arguments and cannot
        // invalidate anything.
        let now_tick = unsafe { GetTickCount64() };
        Some(Duration::from_millis(tick_silence_ms(now_tick, info.tick)))
    }
}

#[cfg(not(windows))]
mod windows_input {
    use std::time::Duration;

    /// Non-Windows placeholder: the input signal is unmeasured (see
    /// the module docs — the verdict's `None` arm keeps the host
    /// not-idle rather than guessing).
    pub fn input_silence() -> Option<Duration> {
        None
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// The wrap-safe tick delta: the 32-bit modular read is the true
    /// silence whenever the silence is below the tick counter's 49.7
    /// day wrap — including the arm the zero-extending subtraction got
    /// wrong (uptime past the wrap, recent input) and the boundary
    /// crossing itself.
    #[test]
    fn tick_silence_ms_survives_the_32_bit_wrap() {
        const WRAP: u64 = 1 << 32;

        // Uptime below the wrap: the plain read and the modular read
        // agree.
        assert_eq!(tick_silence_ms(100_000, 90_000), 10_000);

        // Uptime PAST the wrap with recent input (10s ago): dwTime is
        // the low 32 bits of the true last-input tick. The modular
        // read answers the true 10s; the zero-extending subtraction
        // would have answered ~49.7 days of fake silence (the input
        // condition satisfied forever — the reviewer's MAJOR-1).
        let now_tick = WRAP + 100_000;
        let true_last_input = WRAP + 90_000;
        let dw_time = true_last_input as u32;
        assert_eq!(tick_silence_ms(now_tick, dw_time), 10_000);

        // The boundary crossing itself: the true 10ms silence spans
        // the wrap (the last input landed 5ms before the counter
        // rolled, now is 5ms after).
        let now_tick = WRAP + 5;
        let true_last_input = WRAP - 5;
        let dw_time = true_last_input as u32;
        assert_eq!(tick_silence_ms(now_tick, dw_time), 10);

        // Zero silence (the input just happened — the user is typing):
        // exact at any uptime.
        let now_tick = 3 * WRAP + 77;
        assert_eq!(tick_silence_ms(now_tick, now_tick as u32), 0);
    }

    /// The full TSK-08 truth table: the input-silence axis × the CPU
    /// axis, including the `None` (unreadable) arms and both
    /// boundary readings.
    #[test]
    fn idle_verdict_truth_table() {
        let inputs = [
            None,
            Some(IDLE_INPUT_AFTER - Duration::from_secs(1)),
            Some(IDLE_INPUT_AFTER),
            Some(IDLE_INPUT_AFTER + Duration::from_secs(1)),
        ];
        let cpus = [
            None,
            Some(IDLE_CPU_MAX_LOAD - 0.01),
            Some(IDLE_CPU_MAX_LOAD),
            Some(0.99),
        ];
        for input in inputs {
            for cpu in cpus {
                let verdict = idle_verdict(input, cpu);
                let input_ok = input.is_some_and(|s| s >= IDLE_INPUT_AFTER);
                let cpu_ok = cpu.is_some_and(|c| c < IDLE_CPU_MAX_LOAD);
                assert_eq!(
                    verdict,
                    input_ok && cpu_ok,
                    "verdict({input:?}, {cpu:?}) must be both-conditions-and"
                );
            }
        }
    }

    /// Either condition alone is never idle (两条件都满足才进入):
    /// long silence with high load, low load with fresh input.
    #[test]
    fn either_condition_alone_is_not_idle() {
        assert!(!idle_verdict(Some(Duration::from_secs(3600)), Some(0.99)));
        assert!(!idle_verdict(Some(Duration::from_secs(0)), Some(0.01)));
    }

    /// The CPU window: eviction at the span boundary and the mean
    /// over the retained samples (synthetic timestamps — no real
    /// waiting).
    #[test]
    fn cpu_window_evicts_and_averages() {
        let base = std::time::Instant::now();
        let mut window = CpuWindow::new(Duration::from_secs(300));
        assert_eq!(window.mean(), None);

        // One sample: the mean is the sample.
        window.push(base, 0.10);
        assert_eq!(window.mean(), Some(0.10));

        // Two samples inside the span: the mean spans both.
        window.push(base + Duration::from_secs(299), 0.30);
        assert!((window.mean().unwrap() - 0.20).abs() < 1e-6);

        // A sample one second past the first evicts it (5-minute
        // trailing window): the mean now spans the two recent ones.
        window.push(base + Duration::from_secs(301), 0.50);
        assert!((window.mean().unwrap() - 0.40).abs() < 1e-6);
        assert_eq!(window.samples.len(), 2);
    }

    /// A scriptable source for the judge's refresh loop.
    struct ScriptedSource {
        silence: Mutex<Option<Duration>>,
        cpu: Mutex<Option<f32>>,
    }

    impl ScriptedSource {
        fn new(silence: Option<Duration>, cpu: Option<f32>) -> Arc<Self> {
            Arc::new(Self {
                silence: Mutex::new(silence),
                cpu: Mutex::new(cpu),
            })
        }

        fn set(&self, silence: Option<Duration>, cpu: Option<f32>) {
            *self.silence.lock().expect("silence lock") = silence;
            *self.cpu.lock().expect("cpu lock") = cpu;
        }
    }

    impl IdleSource for ScriptedSource {
        fn input_silence(&self) -> Option<Duration> {
            *self.silence.lock().expect("silence lock")
        }

        fn recent_cpu_load(&self) -> Option<f32> {
            *self.cpu.lock().expect("cpu lock")
        }
    }

    /// The judge's refresh loop on the paused clock: the cache starts
    /// not-idle, flips within one tick of the source reaching both
    /// conditions, and flips back within one tick of either breaking
    /// (TSK-09's 立即阻止 bound: one judge tick).
    #[tokio::test(start_paused = true)]
    async fn the_judge_refreshes_the_cached_verdict_within_one_tick() {
        let source = ScriptedSource::new(None, None);
        let judge = IdleJudge::start(source.clone());
        assert!(!judge.verdict(), "the cold start is not idle");

        // No signal yet: still not idle after ticks.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!judge.verdict());

        // Both conditions reach: the verdict flips within a tick.
        source.set(Some(IDLE_INPUT_AFTER), Some(0.10));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(judge.verdict());

        // The CPU condition breaks: the verdict exits within a tick.
        source.set(Some(IDLE_INPUT_AFTER), Some(0.80));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!judge.verdict());

        // Back to both: it re-enters.
        source.set(Some(IDLE_INPUT_AFTER + Duration::from_secs(1)), Some(0.10));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(judge.verdict());

        // Fresh input breaks the other condition (键鼠输入打破闲时).
        source.set(Some(Duration::from_secs(0)), Some(0.10));
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!judge.verdict());
    }

    /// The production source's smoke lane: the CPU read primes then
    /// answers a bounded fraction, and (on Windows) the input call
    /// itself succeeds. Neither asserts a *value* — the host's real
    /// load and input are environment, not contract.
    #[test]
    fn os_idle_source_smoke() {
        let source = OsIdleSource::new();
        assert_eq!(
            source.recent_cpu_load(),
            None,
            "the first read primes the counters only"
        );
        // A real interval between reads (sysinfo needs one for the
        // delta) — real time, bounded.
        std::thread::sleep(Duration::from_millis(300));
        let load = source.recent_cpu_load().expect("the second read samples");
        assert!(
            (0.0..=1.0).contains(&load),
            "the load fraction stays in range (got {load})"
        );
        #[cfg(windows)]
        assert!(
            windows_input::input_silence().is_some(),
            "GetLastInputInfo succeeds on Windows"
        );
    }

    /// The guard makes a second consumer safe (T 4.7): a read inside
    /// [`sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`] of the previous
    /// refresh answers the **last computed sample** (the exact same
    /// value — a duplicate of the other reader's measurement), never
    /// a zero-delta refresh (bogus on every platform; on Windows a
    /// false 100% reading that would shrink the gate for nothing).
    #[test]
    fn the_sampler_guard_answers_the_last_sample_inside_the_window() {
        let mut sampler = CpuSampler::default();
        // The priming read: no baseline yet.
        assert_eq!(sampler.sample(), None);
        std::thread::sleep(Duration::from_millis(300));
        let measured = sampler
            .sample()
            .expect("a real interval has elapsed; the sample is valid");
        // The immediate re-read is inside the guard: the exact cached
        // value comes back (no bogus zero-delta refresh).
        assert_eq!(sampler.sample(), Some(measured));
    }

    /// The point sample and the window mean ride one guarded sampler:
    /// back-to-back reads inside the guard answer the same underlying
    /// measurement, and the window read alone pushes into the window
    /// (the judge's estimate keeps its own cadence — the monitor's
    /// point reads never double-count into the 5-minute mean).
    #[test]
    fn point_samples_and_window_reads_share_one_guarded_sampler() {
        let source = OsIdleSource::new();
        assert_eq!(source.cpu_sample(), None, "the first point read primes");
        std::thread::sleep(Duration::from_millis(300));
        let point = source
            .cpu_sample()
            .expect("a real interval has elapsed; the point read samples");
        // The immediate window read is inside the guard: it measures
        // nothing new — the same value lands in the window.
        let mean = source
            .recent_cpu_load()
            .expect("the guarded window read answers the mean of its one sample");
        assert_eq!(mean, point);
        // The point read pushed nothing: the window still holds one
        // sample (its mean is that sample).
        let again = source
            .recent_cpu_load()
            .expect("the second guarded window read answers");
        // Both guarded reads pushed the same single measurement's
        // value — the mean stays that value.
        assert_eq!(again, point);
    }

    /// The trait's default point sample is `None` — a source that
    /// cannot measure point samples never triggers a shrink (the
    /// conservative direction; the judge's scripted test source takes
    /// the default).
    #[test]
    fn the_default_point_sample_is_none() {
        let source = ScriptedSource::new(None, None);
        assert_eq!(source.cpu_sample(), None);
    }
}
