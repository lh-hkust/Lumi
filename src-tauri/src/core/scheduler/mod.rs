//! The scheduler core (T 3.6, FR-SC-02/03/05): when a download task
//! produces a run.
//!
//! # What this module owns — and what it deliberately does not
//!
//! The scheduler **only computes timing**. Every run it starts goes
//! through [`WorkEngine::spawn_run`] — the TSK-02 mutex, the gate, the
//! executors, the run rows all stay the engine's (调度器不直接写 run
//! 行; the one table the scheduler writes is the `task` row's
//! `next_run_at` projection). The Run/Item state machines are
//! untouched: no transition, no edge, no presentation changed.
//!
//! The two trigger kinds (task-model §4.1):
//!
//! * **`Interval`** (FR-SC-02, TSK-01): fire when the newest run's
//!   *start* is `interval` old — the anchor is the `run` table's
//!   `started_at` (falling back to `queued_at` for a run that never
//!   started), read fresh on every evaluation so a restarted process
//!   picks the last run's anchor up from disk. A task with no run yet
//!   is immediately due (the first fire needs no elapsed time — see
//!   the ASSUMPTIONS in `evaluate`'s docs).
//! * **`Idle`** (FR-SC-03): fire when the idle predicate holds **and**
//!   the newest run's start is `min_gap` old (default 4h). The idle
//!   *judgment* — TSK-08's key/mouse + CPU sampling — is T 3.7's; this
//!   task ships the injectable [`IdlePredicate`] with the always-true
//!   stand-in (非闲时约束: with it, an Idle task fires purely on
//!   min_gap). T 3.7 injects the real sampler and TSK-09's
//!   run-continues semantics need nothing here — the scheduler never
//!   aborts a started run.
//!
//! * **TSK-06 (启动补跑, T 3.7)** — the startup layer below. The loop
//!   boots **holding every fire**: while the app is starting (and for
//!   [`STARTUP_CATCHUP_DELAY`] after startup completes), no run is
//!   started — the would-be fires are latched as the startup
//!   catch-up wave. At the wave's release the latched tasks fire once
//!   each, merged however many triggers were missed (跨 2 触发点或
//!   12 小时都只补一次), and *after* any user-started run already
//!   waiting on the gate (TSK-07's manual-priority, A3). Idle tasks
//!   never join the wave (TSK-07/A2: 闲时任务错过窗口不补跑 — their
//!   held trigger waits for the idle gate instead). See
//!   [`StartupPhase`] and the loop's docs for the exact shapes.
//! * **TSK-08 (闲时判定, T 3.7)** — the injectable predicate now has a
//!   real implementation: [`idle::IdleJudge`] samples an injectable
//!   [`idle::IdleSource`] (Windows `GetLastInputInfo` + sysinfo CPU)
//!   at a 1s cadence and caches the both-conditions verdict. TSK-09's
//!   "an idle run keeps running when the window exits" needs nothing
//!   here — the predicate gates *starts* only.
//!
//! # The coalesce semantics (TSK-02..05)
//!
//! * **TSK-02 (任务级互斥)** — the engine's `spawn_run` enforces it; a
//!   scheduled fire that lands on an active run gets
//!   `SpawnOutcome::Coalesced` back and becomes a pending merge.
//! * **TSK-03 (触发合并)** — a fire the engine coalesced is remembered
//!   as exactly one `PendingCatchup` flag: *not* queued, *not*
//!   counted. When the run it merged onto reaches a terminal, the flag
//!   arms at `finished_at + 2 minutes` ([`COALESCE_CATCHUP_DELAY`])
//!   and fires once — a makeup run. N missed elapses during one active
//!   run still merge into that single flag (不堆积: at most one makeup
//!   per merge episode, never a queue). If the makeup itself
//!   coalesces (the user manually started a run in the window), it
//!   re-merges: the flag goes back to awaiting that run's terminal.
//! * **TSK-04 (禁用不触发)** — a `disabled` task's evaluation drops
//!   everything: the pending flag, the projection, any fire. Missed
//!   triggers are discarded, not compensated.
//! * **TSK-05 (跨任务并发)** — nothing here: the engine's gate bounds
//!   the executing bodies; several scheduled tasks firing at the same
//!   instant simply queue on it.
//!
//! # The loop's shape
//!
//! One background task ([`Scheduler::start`]) runs
//! evaluate-all → sleep-until-next-event, forever:
//!
//! * each pass re-reads the scheduled tasks (both states — the
//!   disabled ones are visited to drop their bookkeeping), the newest
//!   run of each, and applies the pure [`evaluate`] decision;
//! * the sleep target is the earliest interesting instant across the
//!   tasks, bounded by the rescan tick (a task created or edited
//!   mid-sleep is picked up within [`SchedulerConfig::rescan_tick`],
//!   or at once via [`SchedulerHandle::kick`] — T 3.8's entry);
//! * while waiting on something the database cannot announce (a run's
//!   terminal while a merge is pending, or the idle predicate's flip),
//!   the loop polls at [`SchedulerConfig::poll_tick`] instead of
//!   sleeping to a deadline.
//!
//! Every SQLite touch goes through `spawn_blocking` — SQLite never
//! runs on an async worker or the render thread (AGENTS.md), and the
//! loop itself blocks nothing (真实现不阻塞 UI).
//!
//! # ASSUMPTIONS (flagged for the phase review)
//!
//! * **First fire is immediate** — a scheduled task with no run yet is
//!   due on its first evaluation *once the startup window is past*.
//!   FR-SC-02's acceptance only pins the repeat case (上轮开始满
//!   interval → 新 Run); "no last run" is vacuously ≥ the interval,
//!   and TSK-06's own catch-up rule (a past `next_run_at` fires)
//!   agrees with the immediate reading. The task created *after* the
//!   startup window (T 3.8's save action) still fires on its first
//!   evaluation — the startup layer has left the stage by then.
//! * **The startup wave swallows every would-be fire before its
//!   release** — a task that becomes naturally due *during* the 30s
//!   window (not missed while offline, just unlucky timing) is held
//!   with the wave and released at the same deadline. The letter of
//!   TSK-06 attaches the delay to the missed-trigger catch-up; this
//!   reads the window's *purpose* (不打断启动、避开启动期资源竞争)
//!   as covering every run the scheduler would start inside it —
//!   the distinction is unobservable in the acceptance scenarios
//!   (the wave is one batch either way) and keeps the mechanism
//!   race-free (the first evaluation pass may land before or after
//!   the startup-complete mark; both orders latch the same set).
//! * **Manual-priority is a release-time deferment, not a gate
//!   priority** — A3 (补跑与手动同时排队 → 手动优先) is implemented by
//!   holding the latched release while any *user-started* run sits
//!   `queued` on the gate: the catch-up never enters the queue behind
//!   (or beside) a waiting manual run, so when a slot frees the
//!   manual run is the only waiter and takes it deterministically.
//!   Runs the scheduler itself fired do not defer the wave (TSK-07
//!   orders catch-up against *manual* runs); a manual run that
//!   arrives in the millisecond between the check and the spawn can
//!   still queue alongside the catch-up — the gate wakes its waiters
//!   FIFO-fair, so what that race decides is the *registration
//!   order* of the two acquires, and the scenario's "同时排队" is a
//!   stable state (the manual run already queued), not that race.
//! * **The makeup arms at the observed terminal + 2min** — the
//!   scheduler learns a run's terminal by polling, so the window
//!   starts from its observation (≤ one poll tick after the true
//!   terminal in the live app, 1s by default), and the fire lands at
//!   the window's end, not immediately: the window exists to let the
//!   just-finished run settle and the gate drain. TSK-03's "终态后 2
//!   分钟内补跑一次" reads as "2 minutes after the (observed)
//!   terminal, once".
//! * **The makeup of an Idle task consults the idle predicate** — it
//!   is a new run, and TSK-09 says 新 Run 不在非闲时启动. The Idle
//!   judge's cached verdict answers that gate.
//! * **`PendingCatchup` is process-memory** — a crash drops at most
//!   one merged makeup; the natural interval re-fire (or the next
//!   startup's scan, which re-finds the same past `next_run_at`)
//!   recovers the missed work. The flag is deliberately not a durable
//!   obligation: 不排队不计数. The T 3.7 latch set is process-memory
//!   for the same reason.
//! * **The anchor falls back to `queued_at`** for a run whose
//!   `started_at` is NULL (a gate-parked run; terminal runs always
//!   carry `started_at` through the state machine's edges) — the
//!   projection drift is the gate wait, and the next evaluation
//!   re-reads the real anchor.
//! * **A scheduler-fired run anchors on the fire instant** (the
//!   scheduler's own clock), while a foreign newest run (manual, or
//!   from a previous process) anchors through the wall-stamp mapping.
//!   In the live app the two agree exactly (the clocks run together);
//!   the split exists because the *test* clock's two axes diverge by
//!   design (the paused axis advances while the wall axis stands
//!   still), and the run rows' stamps ride the wall axis — anchoring
//!   the scheduler's own fires on its own clock keeps the paused-clock
//!   suites exact instead of skewed.

mod clock;
mod idle;
mod power;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::core::acquisition::task::{
    RunRecord, TaskId, TaskModelStore, TaskRecord, TaskState, TriggerKind,
};
use crate::core::acquisition::throttle::PlatformBreakers;
use crate::core::acquisition::WorkEngine;
use crate::core::acquisition::{SpawnOutcome, TaskModelError};

pub use clock::{format_wall_utc, parse_wall_utc, ScheduleClock, TokioScheduleClock};
pub use idle::{
    idle_verdict, IdleJudge, IdleSource, OsIdleSource, IDLE_CPU_MAX_LOAD, IDLE_CPU_WINDOW,
    IDLE_INPUT_AFTER, IDLE_JUDGE_TICK,
};
// T B2-02 (TSK-10): the power seam — a pure new module (the declaration
// and re-export are this file's only changes; the idle-judgment logic
// itself is untouched — the wrapper is transparent to it).
pub use power::{
    persisted_battery_protection, system_power_source, BatteryAwareIdle, FakePowerSource,
    PowerStateSource, BATTERY_IDLE_PROTECTION_SETTING_KEY,
};

// ---------------------------------------------------------------------------
// The idle predicate (FR-SC-03's injectable half)
// ---------------------------------------------------------------------------

/// Whether the host is currently in an idle window (TSK-08's judgment,
/// abstracted as an injectable predicate — T 3.6 registers the trigger
/// and the min_gap; T 3.7's real answer is [`IdleJudge`], the cached
/// verdict a 1s sampling task keeps fresh over an [`IdleSource`]).
///
/// The check is synchronous and cheap: the judge's cached verdict is
/// an atomic read, never a measurement on the scheduler's wake path.
/// TSK-09's "an idle run keeps running when the window exits" needs
/// nothing here — the predicate gates *starts* only, and the
/// scheduler never aborts a started run.
pub trait IdlePredicate: Send + Sync {
    /// The current idle verdict.
    fn is_idle(&self) -> bool;
}

/// The default predicate: always idle (恒真 — 非闲时约束). The app
/// wiring injects [`IdleJudge`] over [`OsIdleSource`] in its place;
/// the stand-in remains the seam's zero-dependency default for tests
/// and any wiring that runs without a sampler (an `Idle` task fires
/// purely on its min_gap cadence there).
pub struct AlwaysIdle;

impl IdlePredicate for AlwaysIdle {
    fn is_idle(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// The pure evaluation (table-testable, no I/O)
// ---------------------------------------------------------------------------

/// The scheduler's view of a task's newest run: the coalesce regime's
/// facts, with the interval anchor already resolved onto the
/// scheduler's monotonic axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunFacts {
    /// Whether the run is still in a non-terminal state (TSK-02's
    /// active run — a fire now would coalesce).
    pub is_active: bool,
    /// The interval anchor: 上次 Run 开始时间 (falling back to the
    /// queue stamp for a run that never started — see the module
    /// docs' last assumption).
    pub anchor: Instant,
}

/// The wall-stamp anchor read for a run the scheduler did not spawn
/// (a manual run, or one a previous process left): the row's
/// `started_at`/`queued_at` mapped through the clock. Exact in the
/// live app (the two axes agree); the paused-clock suites rely on the
/// scheduler's own remembered anchor for the runs it fired instead.
fn wall_anchor(run: &RunRecord, clock: &dyn ScheduleClock) -> Instant {
    run.started_at
        .as_deref()
        .or(Some(run.queued_at.as_str()))
        .and_then(parse_wall_utc)
        .map(|wall| clock.instant_of(wall))
        .unwrap_or_else(|| clock.now())
}

/// One task's remembered merge (TSK-03): the flag is the whole state —
/// a queue entry it is not, a counter it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingCatchup {
    /// The merged trigger waits for the run it coalesced onto to reach
    /// a terminal; the fire time is unknown until then (the loop
    /// polls).
    Awaiting,
    /// The run reached its terminal and the makeup is armed at
    /// `terminal + 2min`.
    Armed {
        /// When the makeup fires.
        fire_at: Instant,
    },
}

/// What one evaluation of a task decided. The loop applies the action
/// first (a fire calls `spawn_run`, whose outcome owns the pending
/// bookkeeping), then keeps the bookkeeping and projection in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TaskPlan {
    /// Fire a run through `spawn_run` now.
    pub fire: bool,
    /// The pending-merge state to hold after this evaluation (ignored
    /// on `fire` — the spawn's outcome decides it).
    pub pending: Option<PendingCatchup>,
    /// The `next_run_at` projection to persist (`None` clears the
    /// column; ignored on `fire` — the new run's own row decides it on
    /// the next evaluation).
    pub next_run_at: Option<Instant>,
    /// The earliest instant this task next matters.
    pub wake_at: Option<Instant>,
    /// Wake at the poll tick instead of a deadline (waiting on the
    /// run-table's terminal or the predicate's flip).
    pub poll: bool,
}

/// TSK-03's makeup window: a merged trigger fires once, this long
/// after the previous run's terminal.
pub const COALESCE_CATCHUP_DELAY: Duration = Duration::from_secs(120);

/// TSK-06's catch-up window: the startup wave releases this long
/// after startup completes (延迟到启动完成 30s 后 — 不打断启动、避开
/// 启动期资源竞争).
pub const STARTUP_CATCHUP_DELAY: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// The startup phase (TSK-06/07, T 3.7)
// ---------------------------------------------------------------------------

/// The scheduler's startup phase — which fires may leave the loop.
///
/// ```text
/// Booting ──mark_startup_complete()──▶ Grace { deadline } ──now≥deadline──▶ Live
/// ```
///
/// * **Booting** — the loop runs (projections, breaker bindings, the
///   first-pass wall scan) but *no* fire leaves: every would-be fire
///   is latched into the catch-up wave. The phase lasts from loop
///   start until the wiring marks startup complete (the Tauri setup
///   callback's return — milliseconds in the live app; the suites
///   control it).
/// * **Grace** — startup complete observed; the wave (and any other
///   held fire) releases at `deadline = mark instant + 30s`. Holds
///   and latches keep accumulating exactly as in Booting (the first
///   evaluation pass may land on either side of the mark; both
///   orders latch the same set — see the module docs' ASSUMPTIONS).
/// * **Live** — normal T 3.6 semantics; the latched wave fires once
///   each, after any queued manual run (TSK-07).
///
/// A scheduler that is never marked never fires — the wiring marks
/// unconditionally at setup's end, and the suites mark through the
/// harness; the sharp edge is deliberate (an un-marked scheduler is
/// a wiring bug, not a scheduling state to guess around).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupPhase {
    /// Loop live, startup not yet complete: fires are latched, never
    /// spawned.
    Booting,
    /// Startup complete; the wave releases at the deadline.
    Grace {
        /// When held fires may leave the loop.
        deadline: Instant,
    },
    /// Normal operation.
    Live,
}

/// The phase snapshot one evaluation works with (the Grace→Live
/// conversion is applied on read so the deadline is honored even
/// when the loop's sleep overran it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Fires are held; `None` while Booting (no deadline yet), the
    /// Grace deadline otherwise.
    Holding(Option<Instant>),
    /// Fires may leave.
    Live,
}

impl Phase {
    /// The instant held fires wait for (`None` = poll until the phase
    /// changes — no deadline exists yet).
    fn deadline(&self) -> Option<Instant> {
        match *self {
            Phase::Holding(deadline) => deadline,
            Phase::Live => None,
        }
    }
}

/// The pure scheduling decision for one task — everything except the
/// spawn call, so the whole TSK-02..04 matrix is table-testable with
/// no clock, no store, no engine.
///
/// Inputs: the scheduler's `now`; the task's state; its trigger; the
/// newest run's facts (or `None` — never ran); the pending-merge flag;
/// and the idle predicate's current verdict (only consulted for
/// `Idle` triggers).
///
/// Precedence: **disabled > pending merge > cadence**. A disabled task
/// drops everything (TSK-04). A pending merge outranks the cadence —
/// more elapses merge into the standing flag instead of stacking. The
/// cadence itself: due (`now ≥ anchor + period`) with the idle gate
/// satisfied → fire; otherwise wait until the anchor's next elapse.
pub(crate) fn evaluate(
    now: Instant,
    state: TaskState,
    trigger: &TriggerKind,
    latest: Option<&RunFacts>,
    pending: Option<PendingCatchup>,
    idle: bool,
) -> TaskPlan {
    if state == TaskState::Disabled {
        // TSK-04: 禁用不触发不补跑 — every missed trigger (including a
        // standing merge) is dropped, the projection with it.
        return TaskPlan::default();
    }
    let idle_gated = matches!(trigger, TriggerKind::Idle { .. });
    if let Some(pending) = pending {
        return evaluate_pending(now, latest, pending, idle_gated, idle);
    }
    let period = trigger_period(trigger);
    let anchor = latest.map(|run| run.anchor);
    let due = match anchor {
        None => true,
        Some(anchor) => now >= anchor + period,
    };
    if due {
        if idle_gated && !idle {
            // The gap is satisfied but the host is not idle: poll for
            // the predicate's flip (TSK-09's start gate).
            return TaskPlan {
                next_run_at: anchor.map(|a| a + period).or(Some(now)),
                poll: true,
                ..TaskPlan::default()
            };
        }
        return TaskPlan {
            fire: true,
            ..TaskPlan::default()
        };
    }
    let at = anchor.expect("an anchored run is due-checked") + period;
    TaskPlan {
        next_run_at: Some(at),
        wake_at: Some(at),
        ..TaskPlan::default()
    }
}

/// The pending-merge branch of [`evaluate`] (TSK-03).
///
/// The makeup arms at **the scheduler's observation of the terminal**
/// plus the 2-minute window — the terminal is only learnable by
/// polling, so the observation is the earliest truthful instant the
/// scheduler has; in the live app it lags the true terminal by at
/// most one poll tick (1s by default), keeping the fire inside
/// 终态后 2 分钟 (modulo that tick).
fn evaluate_pending(
    now: Instant,
    latest: Option<&RunFacts>,
    pending: PendingCatchup,
    idle_gated: bool,
    idle: bool,
) -> TaskPlan {
    let fire_at = match pending {
        PendingCatchup::Armed { fire_at } => fire_at,
        PendingCatchup::Awaiting => {
            let Some(run) = latest else {
                // The run the merge sat on vanished without a terminal
                // (impossible through the engine — the sweep closes
                // non-terminal runs first). Drop the stale flag.
                return TaskPlan::default();
            };
            if run.is_active {
                // Still merging: the fire time is the run's terminal +
                // the window, unknown until the terminal lands.
                return TaskPlan {
                    pending: Some(PendingCatchup::Awaiting),
                    poll: true,
                    ..TaskPlan::default()
                };
            }
            // The terminal landed (observed at this evaluation): arm
            // the makeup at now + the 2-minute window.
            now + COALESCE_CATCHUP_DELAY
        }
    };
    if now >= fire_at {
        if idle_gated && !idle {
            // The makeup is a new run: the idle gate applies (the
            // module docs' ASSUMPTION on TSK-09).
            return TaskPlan {
                pending: Some(PendingCatchup::Armed { fire_at }),
                next_run_at: Some(fire_at),
                poll: true,
                ..TaskPlan::default()
            };
        }
        return TaskPlan {
            fire: true,
            ..TaskPlan::default()
        };
    }
    TaskPlan {
        pending: Some(PendingCatchup::Armed { fire_at }),
        next_run_at: Some(fire_at),
        wake_at: Some(fire_at),
        ..TaskPlan::default()
    }
}

/// A trigger's period: the `Interval`'s interval, the `Idle`'s min_gap.
/// (Manual tasks never reach the scheduler — the store's query filters
/// them — so the arm cannot fire; the `unwrap_or` documents the
/// unreachable fallback.)
fn trigger_period(trigger: &TriggerKind) -> Duration {
    match trigger {
        TriggerKind::Interval { seconds } => Duration::from_secs(*seconds),
        TriggerKind::Idle { min_gap_secs } => Duration::from_secs(*min_gap_secs),
        TriggerKind::Manual => Duration::from_secs(0),
    }
}

// ---------------------------------------------------------------------------
// The scheduler
// ---------------------------------------------------------------------------

/// Tuning knobs the wiring and the tests inject. Defaults are the live
/// app's: a 1s poll while waiting on an unannounced event, a 30s
/// re-scan bound so task edits nobody kicked surface within half a
/// minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    /// The poll cadence while waiting on something the database cannot
    /// announce: a pending merge's run terminal, or the idle
    /// predicate's flip.
    pub poll_tick: Duration,
    /// The re-scan bound: task creations and edits nobody kicked are
    /// picked up within this window (a [`SchedulerHandle::kick`]
    /// short-circuits it to at once).
    pub rescan_tick: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            poll_tick: Duration::from_secs(1),
            rescan_tick: Duration::from_secs(30),
        }
    }
}

/// The running scheduler's controls: a kick for immediate
/// re-evaluation (T 3.8's task-edit entry), the TSK-06 startup
/// mark, and a stop for a graceful shutdown (the loop parks on its
/// next wake otherwise). Cloning shares the controls (the loop's
/// join handle rides behind an `Arc` — several holders may stop or
/// mark; the join itself is best-effort for the last holder).
#[derive(Clone)]
pub struct SchedulerHandle {
    stop: Arc<AtomicBool>,
    kick: Arc<Notify>,
    phase: Arc<Mutex<StartupPhase>>,
    clock: Arc<dyn ScheduleClock>,
    join: Arc<JoinHandle<()>>,
}

impl SchedulerHandle {
    /// Wakes the loop for an immediate re-evaluation — the wiring
    /// point task-editing surfaces (T 3.8) use so a saved interval
    /// re-computes `next_run_at` at once (FR-SC-07-A1's rule).
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    /// Declares startup complete (TSK-06): the catch-up wave opens its
    /// release window now + [`STARTUP_CATCHUP_DELAY`]. The wiring
    /// calls this exactly once, at the setup sequence's end — the
    /// documented "启动完成" instant (see the module docs). Idempotent
    /// but meaningful once: a second call while still in Grace would
    /// re-extend the deadline, so the phase only moves forward
    /// (Booting → Grace; an already-Grace/Live scheduler ignores it).
    pub fn mark_startup_complete(&self) {
        let mut phase = self.phase.lock().expect("startup phase lock");
        if matches!(*phase, StartupPhase::Booting) {
            let deadline = self.clock.now() + STARTUP_CATCHUP_DELAY;
            *phase = StartupPhase::Grace { deadline };
            tracing::info!(
                ?deadline,
                delay = ?STARTUP_CATCHUP_DELAY,
                "startup complete: the catch-up wave opens (TSK-06)"
            );
            drop(phase);
            self.kick.notify_one();
        }
    }

    /// Stops the loop at its next wake (idempotent). The in-flight
    /// evaluation finishes; runs it already started run to their
    /// terminals — the scheduler never aborts work.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.kick.notify_one();
    }

    /// Joins the loop's task (after [`Self::stop`]) — effective for
    /// the handle's **last** holder: the `Arc` unwraps and awaits;
    /// while another holder keeps it (the managed state), the caller
    /// still stopped the loop and simply does not wait on it.
    pub async fn join(self) {
        if let Ok(join) = Arc::try_unwrap(self.join) {
            let _ = join.await;
        }
    }
}

/// The scheduler core: one background loop computing *when* tasks run,
/// triggering through [`WorkEngine::spawn_run`] only.
pub struct Scheduler {
    engine: Arc<WorkEngine>,
    store: Arc<TaskModelStore>,
    clock: Arc<dyn ScheduleClock>,
    idle: Arc<dyn IdlePredicate>,
    /// The breaker table the cooldown bindings publish to (挂账 1's
    /// wiring); `None` when the scheduler runs without one (the
    /// pure-evaluation tests' world).
    breakers: Option<Arc<PlatformBreakers>>,
    config: SchedulerConfig,
    /// Per-task merge flags (TSK-03) — process-memory by design.
    pending: Mutex<HashMap<TaskId, PendingCatchup>>,
    /// The instant each task's scheduler-fired run started, keyed by
    /// the run it fired: the **exact** anchor on the scheduler's own
    /// clock (a run the scheduler fires anchors at the fire instant;
    /// a foreign run — manual, or from a previous process — falls
    /// back to the wall-stamp mapping, which is exact in the live
    /// app). The entry goes stale the moment a newer run exists and
    /// is ignored then, so the map self-cleans.
    fire_anchors: Mutex<HashMap<TaskId, FiredAnchor>>,
    /// The last published cooldown bindings (change detection only).
    last_bindings: Mutex<Option<HashMap<String, Duration>>>,
    /// TSK-06's catch-up wave: the tasks whose fire the startup window
    /// holds (Interval triggers only — A2: Idle tasks never catch
    /// up). Process-memory like `pending`; the latch is spent when the
    /// wave releases it (the spawn's outcome owns whatever follows).
    catchup: Mutex<HashSet<TaskId>>,
    /// Whether the one-shot startup wall scan (TSK-06's
    /// `next_run_at < now` read, the cross-reboot authority) already
    /// ran — the scan happens on the first evaluation pass.
    startup_scan_done: AtomicBool,
    /// The TSK-06 startup phase (shared with the handle's mark).
    phase: Arc<Mutex<StartupPhase>>,
    stop: Arc<AtomicBool>,
    kick: Arc<Notify>,
}

/// One task's remembered fire: the run it started and when.
#[derive(Debug, Clone, Copy)]
struct FiredAnchor {
    /// The run this anchor belongs to (staleness check).
    run_id: crate::core::acquisition::task::RunId,
    /// The fire instant on the scheduler's clock.
    at: Instant,
}

impl Scheduler {
    /// Assembles the scheduler over the engine and its task store (the
    /// same `Arc<TaskModelStore>` the engine writes through), the
    /// injectable clock and idle predicate, and — optionally — the
    /// engine's breaker table for the cooldown bindings.
    pub fn new(
        engine: Arc<WorkEngine>,
        store: Arc<TaskModelStore>,
        clock: Arc<dyn ScheduleClock>,
        idle: Arc<dyn IdlePredicate>,
        breakers: Option<Arc<PlatformBreakers>>,
        config: SchedulerConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            store,
            clock,
            idle,
            breakers,
            config,
            pending: Mutex::new(HashMap::new()),
            fire_anchors: Mutex::new(HashMap::new()),
            last_bindings: Mutex::new(None),
            catchup: Mutex::new(HashSet::new()),
            startup_scan_done: AtomicBool::new(false),
            phase: Arc::new(Mutex::new(StartupPhase::Booting)),
            stop: Arc::new(AtomicBool::new(false)),
            kick: Arc::new(Notify::new()),
        })
    }

    /// Starts the background loop and returns its controls. The first
    /// evaluation runs immediately — but while the startup phase
    /// holds (until [`SchedulerHandle::mark_startup_complete`] plus
    /// [`STARTUP_CATCHUP_DELAY`]), every fire it would start is
    /// latched into the catch-up wave instead (TSK-06; see the module
    /// docs).
    ///
    /// The loop is spawned with `tokio::spawn`, which requires an
    /// ambient runtime handle: callers outside a runtime context
    /// (the app wiring's setup callback runs on the main thread)
    /// must enter one first — e.g. wrap the call in
    /// `tauri::async_runtime::block_on`. The test suites run inside
    /// `#[tokio::test]` contexts where the ambient handle exists.
    pub fn start(self: Arc<Self>) -> SchedulerHandle {
        let scheduler = Arc::clone(&self);
        let join = tokio::spawn(async move {
            scheduler.run().await;
        });
        SchedulerHandle {
            stop: Arc::clone(&self.stop),
            kick: Arc::clone(&self.kick),
            phase: Arc::clone(&self.phase),
            clock: Arc::clone(&self.clock),
            join: Arc::new(join),
        }
    }

    /// The loop: evaluate everything, sleep to the earliest next event
    /// (bounded by the rescan tick), repeat. A kick wakes it early; a
    /// stop ends it at the next wake.
    async fn run(self: Arc<Self>) {
        while !self.stop.load(Ordering::Relaxed) {
            let now = self.clock.now();
            let wake = self.evaluate_all().await;
            // Bound the sleep: unknown events poll, everything else
            // wakes at its deadline, and the rescan tick caps both so
            // un-kicked task edits surface.
            let deadline = wake
                .map(|at| at.min(now + self.config.rescan_tick))
                .unwrap_or(now + self.config.rescan_tick)
                .max(now + Duration::from_millis(1));
            let sleep = tokio::time::sleep_until(deadline);
            tokio::select! {
                _ = sleep => {}
                _ = self.kick.notified() => {}
            }
        }
    }

    /// One evaluation pass over every scheduled task; returns the
    /// earliest instant anything next matters (the loop adds the poll
    /// and rescan bounds itself). The **first** pass also runs TSK-06's
    /// startup wall scan (the one-shot `next_run_at < now` read — the
    /// cross-reboot catch-up's authority, see the module docs).
    async fn evaluate_all(self: &Arc<Self>) -> Option<Instant> {
        let store = Arc::clone(&self.store);
        let tasks = match blocking(move || store.scheduled_tasks()).await {
            Ok(tasks) => tasks,
            Err(error) => {
                tracing::warn!(%error, "the scheduler could not read the scheduled tasks");
                return None;
            }
        };
        let now = self.clock.now();
        self.startup_wall_scan(&tasks);
        let mut wake: Option<Instant> = None;
        for task in &tasks {
            let task_wake = self.evaluate_task(task, now).await;
            wake = match (wake, task_wake) {
                (Some(current), Some(at)) => Some(current.min(at)),
                (None, Some(at)) => Some(at),
                (current, None) => current,
            };
        }
        self.drop_latches_of_vanished_tasks(&tasks);
        self.publish_breaker_bindings(&tasks);
        wake
    }

    /// TSK-06's one-shot startup wall scan (first evaluation pass
    /// only): latch every **active Interval task whose persisted
    /// `next_run_at` is wall-clock past** — the trigger the app
    /// missed while it was not running. Wall math on purpose: the
    /// anchor mapping clamps stamps older than the machine's
    /// monotonic range (a reboot since the run), so the projection is
    /// the only witness that survives a reboot.
    ///
    /// Excluded: `disabled` tasks (TSK-04 — disabled misses are
    /// discarded, not compensated) and `Idle` triggers (TSK-07/A2:
    /// 闲时任务错过窗口不补跑 — and the projection T 3.6 persists for
    /// a gap-satisfied-but-not-idle Idle task points at the past by
    /// design; that projection is a gate hint, never an overdue
    /// trigger — the 尖角 the T 3.6 handover flagged). How many
    /// trigger points the projection overshot does not matter: one
    /// latch, one catch-up (合并为一次).
    fn startup_wall_scan(&self, tasks: &[TaskRecord]) {
        if self.startup_scan_done.swap(true, Ordering::AcqRel) {
            return;
        }
        // `wall_now`, not `wall_of(now)`: the scan is real-wall math
        // (the paused test clock's monotonic advances must not inflate
        // the comparison — its wall axis deliberately stands still).
        let wall_now = self.clock.wall_now();
        let mut latched = self.catchup.lock().expect("catchup latch lock");
        let mut found = 0;
        for task in tasks {
            if task.state != TaskState::Active
                || !matches!(task.trigger, TriggerKind::Interval { .. })
            {
                continue;
            }
            let Some(stamp) = task.next_run_at.as_deref().and_then(parse_wall_utc) else {
                continue;
            };
            if stamp < wall_now {
                latched.insert(task.id);
                found += 1;
            }
        }
        if found > 0 {
            tracing::info!(
                found,
                "startup scan latched overdue tasks into the catch-up wave (TSK-06)"
            );
        }
    }

    /// Latches whose task rows vanished (deleted between passes) are
    /// dropped with them — the wave never fires for a task that no
    /// longer exists.
    fn drop_latches_of_vanished_tasks(&self, tasks: &[TaskRecord]) {
        let mut latched = self.catchup.lock().expect("catchup latch lock");
        if latched.is_empty() {
            return;
        }
        latched.retain(|task_id| tasks.iter().any(|task| task.id == *task_id));
    }

    /// Reads the startup phase with the Grace→Live conversion applied
    /// (a sleep that overran the deadline converts on the next read).
    fn phase_snapshot(&self, now: Instant) -> Phase {
        let mut phase = self.phase.lock().expect("startup phase lock");
        if let StartupPhase::Grace { deadline } = *phase {
            if now >= deadline {
                *phase = StartupPhase::Live;
            }
        }
        match *phase {
            StartupPhase::Booting => Phase::Holding(None),
            StartupPhase::Grace { deadline } => Phase::Holding(Some(deadline)),
            StartupPhase::Live => Phase::Live,
        }
    }

    /// Whether the task's id is latched into the catch-up wave.
    fn is_latched(&self, task_id: TaskId) -> bool {
        self.catchup
            .lock()
            .expect("catchup latch lock")
            .contains(&task_id)
    }

    /// Whether any **user-started** run is currently `queued` on the
    /// gate (TSK-07's manual-priority check). A queued run is the
    /// scheduler's own iff it is the run `fire_anchors` remembers for
    /// its task; anything else was started by the user (a fresh
    /// process's queue is empty — the crash sweep closed every
    /// non-terminal run before the loop started).
    ///
    /// A read failure does not hold the wave (the priority is a
    /// best-effort ordering, not a safety property): the error is
    /// logged and the check answers no.
    async fn manual_run_queued(&self) -> bool {
        let store = Arc::clone(&self.store);
        let queued = match blocking(move || store.queued_runs()).await {
            Ok(queued) => queued,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the catch-up release could not read the queued runs; proceeding"
                );
                return false;
            }
        };
        let anchors = self.fire_anchors.lock().expect("fire anchors lock");
        queued.iter().any(|run| {
            anchors
                .get(&run.task_id)
                .map(|fired| fired.run_id != run.id)
                .unwrap_or(true)
        })
    }

    /// One task's evaluation: read its newest run, decide, act.
    async fn evaluate_task(self: &Arc<Self>, task: &TaskRecord, now: Instant) -> Option<Instant> {
        let store = Arc::clone(&self.store);
        let task_id = task.id;
        let latest = match blocking(move || store.latest_run_of_task(task_id)).await {
            Ok(latest) => latest,
            Err(error) => {
                tracing::warn!(task_id = task.id, %error, "the scheduler could not read the newest run");
                // Unreadable now does not mean dropped: retry at the
                // poll cadence rather than skipping the task silently.
                return Some(now + self.config.poll_tick);
            }
        };
        let latest_facts = latest.as_ref().map(|run| {
            // Prefer the remembered fire instant (the exact anchor for
            // a scheduler-fired run); a foreign newest run reads its
            // wall stamps through the clock.
            let remembered = self
                .fire_anchors
                .lock()
                .expect("fire anchors lock")
                .get(&task.id)
                .filter(|fired| fired.run_id == run.id)
                .map(|fired| fired.at);
            let anchor = remembered.unwrap_or_else(|| wall_anchor(run, self.clock.as_ref()));
            RunFacts {
                is_active: !run.state.is_terminal(),
                anchor,
            }
        });
        let pending = self
            .pending
            .lock()
            .expect("pending map lock")
            .get(&task.id)
            .copied();
        // T B2-01 (U16-A1, the reviewed §7-1 fix): while the engine is
        // paused an idle trigger does not fire — otherwise the parked
        // run would start at resume time without re-checking the idle
        // window (an idle run starting at a non-idle moment). Interval
        // triggers still fire and park at the gate (the pause's own
        // semantics — 在闸排队的运行不启动), and the catch-up wave
        // releases into the gate unchanged (TSK-06's obligations hold).
        let idle = matches!(task.trigger, TriggerKind::Idle { .. })
            && self.idle.is_idle()
            && !self.engine.is_paused();
        let plan = evaluate(
            now,
            task.state,
            &task.trigger,
            latest_facts.as_ref(),
            pending,
            idle,
        );

        // T 3.7 (TSK-06): the startup phase wraps the *fire* step —
        // evaluations, bookkeeping, projections, and bindings run
        // from the first pass on, unchanged.
        let phase = self.phase_snapshot(now);
        if phase != Phase::Live {
            if plan.fire {
                // The fire is held. Interval tasks join the catch-up
                // wave (their release fires once, after any queued
                // manual run — TSK-06/07); Idle tasks are held
                // without a latch (A2: their re-release goes through
                // the normal evaluation, which consults the idle
                // gate on every pass).
                if task.state == TaskState::Active
                    && matches!(task.trigger, TriggerKind::Interval { .. })
                {
                    let newly = self
                        .catchup
                        .lock()
                        .expect("catchup latch lock")
                        .insert(task.id);
                    if newly {
                        tracing::debug!(
                            task_id = task.id,
                            "the startup window latched a due fire into the catch-up wave (TSK-06)"
                        );
                    }
                }
                // The wave releases at the deadline; while Booting (no
                // deadline yet) poll — the mark's kick brings the
                // deadline at once.
                return Some(phase.deadline().unwrap_or(now + self.config.poll_tick));
            }
        } else if self.is_latched(task.id) {
            // The wave's release for this task. A disabled task drops
            // its latch (TSK-04: disabled misses are discarded, not
            // compensated) and falls through to the normal disabled
            // bookkeeping, which clears the pending flag and the
            // projection exactly as T 3.6 ever did.
            if task.state != TaskState::Active {
                self.catchup
                    .lock()
                    .expect("catchup latch lock")
                    .remove(&task.id);
                tracing::debug!(
                    task_id = task.id,
                    "the disabled task's latched catch-up is discarded (TSK-04)"
                );
            } else if self.manual_run_queued().await {
                // TSK-07 (A3): a user-started run waiting on the gate
                // outranks the wave — hold the release until the queue
                // holds no manual run (the manual run then takes the
                // next free slot deterministically; see the module
                // docs' ASSUMPTIONS for the release-vs-spawn race
                // note).
                tracing::debug!(
                    task_id = task.id,
                    "the catch-up release defers to the queued manual run (TSK-07)"
                );
                return Some(now + self.config.poll_tick);
            } else {
                tracing::info!(
                    task_id = task.id,
                    "the catch-up wave released its latched fire (TSK-06: one run, however many triggers were missed)"
                );
                // The latched catch-up spawns exactly like a scheduled
                // trigger: TSK-02's mutex applies (an active run
                // coalesces it into the TSK-03 merge — the scan's
                // flag is spent, the runtime merge takes over). The
                // cadence plan is deliberately not re-consulted: the
                // latch *is* the durable obligation (a fresh anchor —
                // a manual run during the window — coalesces, it does
                // not dissolve the missed trigger).
                let (wake, resolved) = self.fire(task, now).await;
                if resolved {
                    self.catchup
                        .lock()
                        .expect("catchup latch lock")
                        .remove(&task.id);
                }
                return wake;
            }
        } else if plan.fire {
            let (wake, _resolved) = self.fire(task, now).await;
            return wake;
        }
        let pending_changed = pending != plan.pending;
        if pending_changed {
            let mut map = self.pending.lock().expect("pending map lock");
            match plan.pending {
                Some(next) => {
                    map.insert(task.id, next);
                }
                None => {
                    map.remove(&task.id);
                }
            }
        }
        self.persist_projection(task, plan.next_run_at).await;
        if plan.poll {
            Some(now + self.config.poll_tick)
        } else {
            plan.wake_at
        }
    }

    /// The fire step shared by the normal cadence and the catch-up
    /// release: one `spawn_run` with the TSK-02/03 outcome
    /// bookkeeping. Returns the wake and whether the spawn
    /// **resolved** (a resolved latch is spent — `Started` fired the
    /// catch-up, `Coalesced` handed it to the merge regime; an error
    /// keeps the latch for the next poll's retry, never dropping a
    /// missed trigger on a transient fault).
    async fn fire(self: &Arc<Self>, task: &TaskRecord, now: Instant) -> (Option<Instant>, bool) {
        match self.engine.spawn_run(task.id).await {
            Ok(SpawnOutcome::Started(run_id)) => {
                // The merge flag is spent; the new run's own start
                // becomes the next anchor. Remember the fire instant
                // (the exact anchor on this clock), and re-evaluate
                // immediately (the loop clamps the wake to now + 1ms)
                // so the fresh run row's projection persists at once —
                // a just-fired task never answers `next_run_at` NULL
                // for a whole period (the T 3.8 plan page reads
                // exactly this).
                self.pending
                    .lock()
                    .expect("pending map lock")
                    .remove(&task.id);
                self.fire_anchors
                    .lock()
                    .expect("fire anchors lock")
                    .insert(task.id, FiredAnchor { run_id, at: now });
                tracing::info!(task_id = task.id, run_id, "the scheduler fired a run");
                (Some(now), true)
            }
            Ok(SpawnOutcome::Coalesced { active_run_id }) => {
                // TSK-03: the trigger merged — one flag, no queue.
                self.pending
                    .lock()
                    .expect("pending map lock")
                    .insert(task.id, PendingCatchup::Awaiting);
                tracing::info!(
                    task_id = task.id,
                    active_run_id,
                    "the scheduled trigger merged onto the active run (TSK-03)"
                );
                (Some(now + self.config.poll_tick), true)
            }
            Err(error) => {
                // A storage fault answering the fire — keep the flag
                // as it stands and retry at the poll cadence (never
                // drop a trigger on a transient error).
                tracing::warn!(
                    task_id = task.id,
                    %error,
                    "the scheduler's spawn_run failed; retrying next poll"
                );
                (Some(now + self.config.poll_tick), false)
            }
        }
    }

    /// Persists the `next_run_at` projection when it changed (parsed
    /// instants compared, so the write happens once per real change,
    /// not once per evaluation).
    async fn persist_projection(self: &Arc<Self>, task: &TaskRecord, desired: Option<Instant>) {
        let stored = task.next_run_at.as_deref().and_then(parse_wall_utc);
        let changed = match (stored, desired) {
            (None, None) => false,
            (Some(a), Some(b)) => a != self.clock.wall_of(b),
            _ => true,
        };
        if !changed {
            return;
        }
        let task_id = task.id;
        let stamp = desired.map(|at| format_wall_utc(self.clock.wall_of(at)));
        let store = Arc::clone(&self.store);
        if let Err(error) = blocking(move || store.set_next_run_at(task_id, stamp.as_deref())).await
        {
            tracing::warn!(task_id, %error, "the scheduler could not persist next_run_at");
        }
    }

    /// 挂账 1's binding: publish each platform's cooldown — one
    /// scheduling period of its most frequent *active* scheduled task
    /// (resolved platforms only; an unresolved task binds after its
    /// first run resolves the target). Wholesale and change-detected,
    /// so a disabled or deleted task self-heals the binding on the
    /// next pass.
    fn publish_breaker_bindings(&self, tasks: &[TaskRecord]) {
        let Some(breakers) = &self.breakers else {
            return;
        };
        let mut bindings: HashMap<String, Duration> = HashMap::new();
        for task in tasks {
            if task.state != TaskState::Active {
                // A disabled task has no next scheduling cycle to bind.
                continue;
            }
            let Some(target) = &task.target else {
                continue;
            };
            let period = trigger_period(&task.trigger);
            bindings
                .entry(target.platform.clone())
                .and_modify(|current| *current = (*current).min(period))
                .or_insert(period);
        }
        let mut last = self.last_bindings.lock().expect("bindings cache lock");
        if last.as_ref() != Some(&bindings) {
            breakers.set_cooldown_overrides(bindings.clone());
            *last = Some(bindings);
        }
    }
}

/// Runs one store operation on the blocking pool (the engine's own
/// `blocking` shape — SQLite never on an async worker). Callers clone
/// the store `Arc` and move it into the closure.
async fn blocking<T, F>(operation: F) -> Result<T, TaskModelError>
where
    F: FnOnce() -> Result<T, TaskModelError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| TaskModelError::Blocked(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Instant {
        // Add a day of headroom so that subtracting hours of intervals
        // never underflows the monotonic clock on fresh-boot / container
        // hosts where the uptime is shorter than the test's lookback.
        Instant::from_std(std::time::Instant::now() + Duration::from_secs(86400))
    }

    fn run_facts(active: bool, anchor: Instant) -> RunFacts {
        RunFacts {
            is_active: active,
            anchor,
        }
    }

    /// The TSK-01/03/04 matrix over `Interval` — the pure core every
    /// integration scenario in `tests/scheduler.rs` drives end to end.
    #[test]
    fn interval_evaluation_table() {
        let now = base();
        let hour = Duration::from_secs(3600);
        let interval = TriggerKind::Interval { seconds: 3600 };

        // No run yet: immediately due (the first fire).
        let plan = evaluate(now, TaskState::Active, &interval, None, None, true);
        assert!(plan.fire);

        // Terminal run, 59 minutes old: wait for the elapse, project it.
        let anchor = now - Duration::from_secs(59 * 60);
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(false, anchor)),
            None,
            true,
        );
        assert!(!plan.fire);
        assert_eq!(plan.pending, None);
        assert_eq!(plan.next_run_at, Some(anchor + hour));
        assert_eq!(plan.wake_at, Some(anchor + hour));
        assert!(!plan.poll);

        // Terminal run, exactly 1 hour old: due (the acceptance's
        // 满 1h → 新 Run).
        let anchor = now - hour;
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(false, anchor)),
            None,
            true,
        );
        assert!(plan.fire);

        // Active run, interval not yet elapsed: wait (the projection
        // still names the elapse; the merge regime starts only when
        // the fire is coalesced).
        let anchor = now - Duration::from_secs(30 * 60);
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(true, anchor)),
            None,
            true,
        );
        assert!(!plan.fire);
        assert_eq!(plan.wake_at, Some(anchor + hour));

        // Active run, interval elapsed: fire (the engine will answer
        // Coalesced and the loop arms the merge).
        let anchor = now - hour;
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(true, anchor)),
            None,
            true,
        );
        assert!(plan.fire);

        // Disabled: everything dropped (TSK-04) — no fire, no merge,
        // no projection, even with a standing pending flag.
        let plan = evaluate(
            now,
            TaskState::Disabled,
            &interval,
            Some(&run_facts(true, anchor)),
            Some(PendingCatchup::Awaiting),
            true,
        );
        assert_eq!(plan, TaskPlan::default());
    }

    /// The TSK-03 merge state machine: awaiting → armed → fire, with
    /// the poll while the merged-onto run is active and the merge
    /// flag never counting missed elapses.
    #[test]
    fn pending_catchup_table() {
        let now = base();
        let interval = TriggerKind::Interval { seconds: 3600 };

        // Awaiting + still-active run: poll, no projection (the makeup
        // time is unknown until the terminal).
        let anchor = now - Duration::from_secs(2 * 3600);
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(true, anchor)),
            Some(PendingCatchup::Awaiting),
            true,
        );
        assert!(!plan.fire);
        assert_eq!(plan.pending, Some(PendingCatchup::Awaiting));
        assert_eq!(plan.next_run_at, None);
        assert!(plan.poll);

        // Awaiting + the terminal observed at THIS evaluation: arm at
        // now + 2min — not before.
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(false, anchor)),
            Some(PendingCatchup::Awaiting),
            true,
        );
        assert!(!plan.fire);
        assert_eq!(
            plan.pending,
            Some(PendingCatchup::Armed {
                fire_at: now + COALESCE_CATCHUP_DELAY
            })
        );
        assert_eq!(plan.next_run_at, Some(now + COALESCE_CATCHUP_DELAY));

        // Armed + the window elapsed: fire the makeup.
        let fire_at = now - Duration::from_secs(1);
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            Some(&run_facts(false, anchor)),
            Some(PendingCatchup::Armed { fire_at }),
            true,
        );
        assert!(plan.fire);

        // Awaiting + no run at all: the stale flag drops (the run
        // vanished outside the engine's guarantees).
        let plan = evaluate(
            now,
            TaskState::Active,
            &interval,
            None,
            Some(PendingCatchup::Awaiting),
            true,
        );
        assert_eq!(plan, TaskPlan::default());
    }

    /// The Idle trigger's table: the predicate gates every start (the
    /// first fire, the cadence elapse, and the armed makeup), and the
    /// min_gap anchors on the last run's start exactly like the
    /// interval.
    #[test]
    fn idle_evaluation_table() {
        let now = base();
        let gap = Duration::from_secs(4 * 3600);
        let idle_trigger = TriggerKind::Idle {
            min_gap_secs: 4 * 3600,
        };

        // No run, idle: fire.
        assert!(evaluate(now, TaskState::Active, &idle_trigger, None, None, true).fire);

        // No run, NOT idle: poll — the gap is vacuously satisfied, the
        // predicate is the only thing holding the fire.
        let plan = evaluate(now, TaskState::Active, &idle_trigger, None, None, false);
        assert!(!plan.fire);
        assert!(plan.poll);

        // Terminal run, gap elapsed, idle: fire.
        let anchor = now - gap;
        assert!(
            evaluate(
                now,
                TaskState::Active,
                &idle_trigger,
                Some(&run_facts(false, anchor)),
                None,
                true
            )
            .fire
        );

        // Terminal run, gap elapsed, NOT idle: poll, projection names
        // the (past) earliest-possible instant.
        let plan = evaluate(
            now,
            TaskState::Active,
            &idle_trigger,
            Some(&run_facts(false, anchor)),
            None,
            false,
        );
        assert!(!plan.fire);
        assert!(plan.poll);
        assert_eq!(plan.next_run_at, Some(anchor + gap));

        // Terminal run, gap short: wait regardless of the predicate.
        let anchor = now - Duration::from_secs(3600);
        for idle in [true, false] {
            let plan = evaluate(
                now,
                TaskState::Active,
                &idle_trigger,
                Some(&run_facts(false, anchor)),
                None,
                idle,
            );
            assert!(!plan.fire);
            assert_eq!(plan.wake_at, Some(anchor + gap));
        }

        // Armed makeup, window elapsed, NOT idle: the idle gate holds
        // the makeup too (a new run is a new start — TSK-09).
        let fire_at = now - Duration::from_secs(1);
        let plan = evaluate(
            now,
            TaskState::Active,
            &idle_trigger,
            Some(&run_facts(false, anchor)),
            Some(PendingCatchup::Armed { fire_at }),
            false,
        );
        assert!(!plan.fire);
        assert_eq!(plan.pending, Some(PendingCatchup::Armed { fire_at }));
        assert!(plan.poll);
        // ...and idle releases it.
        assert!(
            evaluate(
                now,
                TaskState::Active,
                &idle_trigger,
                Some(&run_facts(false, anchor)),
                Some(PendingCatchup::Armed { fire_at }),
                true
            )
            .fire
        );
    }

    /// A pending merge outranks the cadence: while the flag stands,
    /// any number of further elapses still evaluate to the same single
    /// makeup — never a stacked queue (不堆积 is structural: the flag
    /// is one `Option`, not a counter).
    #[test]
    fn the_merge_flag_never_counts_missed_elapses() {
        let now = base();
        let interval = TriggerKind::Interval { seconds: 3600 };
        // Five intervals elapsed since the (still active) run started.
        let anchor = now - Duration::from_secs(5 * 3600);
        for _ in 0..5 {
            let plan = evaluate(
                now,
                TaskState::Active,
                &interval,
                Some(&run_facts(true, anchor)),
                Some(PendingCatchup::Awaiting),
                true,
            );
            assert_eq!(plan.pending, Some(PendingCatchup::Awaiting));
            assert!(!plan.fire);
        }
    }
}
