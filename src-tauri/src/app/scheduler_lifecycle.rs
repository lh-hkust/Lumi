//! The scheduler's lifecycle as the Shell drives it (T 4.6 / FR-SH-09
//! ACT-04).
//!
//! The scheduler is started only while activation is in force. "Not in
//! force" is every state but activated: never activated, expired, a code
//! for another edition, another device's record, an invalid record, an
//! unreadable device identifier. Nothing here rewrites task data — the
//! tasks' enabled flags and next-run projections stay exactly as they
//! are, and resume on their own plans once the device is activated.
//!
//! * **Startup** — the app wiring calls [`ensure_started`] only when the
//!   loaded activation is in force; otherwise no scheduler, and no idle
//!   sampler, exists in the process.
//! * **Activation while running** — the activation command calls
//!   [`ensure_started`] again: idempotent, a second scheduler is never
//!   started (a new code entered while already activated changes nothing).
//! * **Expiry while running** — the monitor re-checks activation against
//!   the wall clock every [`ACTIVATION_RECHECK_INTERVAL`] (ACT-04 — a
//!   fixed re-check, not one long sleep, so it survives clock changes and
//!   any validity length). When activation is no longer in force it
//!   stops the scheduler, clears the cooldown overrides the scheduler
//!   published (so a tripped breaker rests the default ten minutes again,
//!   not one scheduling period), and tells the UI. Runs that already
//!   started finish; no new scheduled run is produced.
//!
//! **The load-shrink monitor rides the same lifecycle (T 4.7 / TSK-13)**:
//! [`ensure_started`] starts it together with the scheduler — sharing one
//! Phase 3 [`OsIdleSource`] with the idle judge (one sampling stack, the
//! point samples feeding the shrink, the window mean feeding the idle
//! verdict) — and [`stop_scheduler`] stops it, upon which the monitor
//! itself restores a shrunk run gate to the configured limit and clears
//! its tray mark (the same self-cleaning stance the stop applies to the
//! breaker overrides). Unactivated, the monitor does not exist: 取不到
//! 数据不收缩, and with activation starting the sampler the shrink logic
//! takes effect on its own.
//!
//! This is Shell wiring: it composes the engine, the task store and the
//! scheduler the composition root already assembles, and changes nothing
//! in `core/`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{Emitter, Manager, Runtime};

use crate::app::activation::{ActivationService, ActivationStatus};
use crate::app::load_shrink;
use crate::core::acquisition::task::TaskModelStore;
use crate::core::acquisition::WorkEngine;
use crate::core::scheduler::{
    system_power_source, BatteryAwareIdle, IdleJudge, IdlePredicate, IdleSource, OsIdleSource,
    Scheduler, SchedulerConfig, SchedulerHandle, TokioScheduleClock,
};

/// How often the running scheduler's activation is re-checked against
/// the wall clock. After an expiry the scheduler may fire a due task for
/// at most one more re-check interval (ACT-04's accepted window).
pub const ACTIVATION_RECHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// The event the UI listens for: the activation state changed while the
/// app was running (the payload is the new [`ActivationStatus`]).
pub const ACTIVATION_CHANGED_EVENT: &str = "activation_changed";

/// The battery guard's live enable bit (T B2-02 / TSK-10 可配置关闭):
/// one shared flag between the scheduler's idle-predicate wrapper (the
/// read side — [`BatteryAwareIdle`]'s enabled conjunct) and the settings
/// command (the flip side — persist-then-flip). Managed at engine
/// assembly, initialized from the persisted
/// `download.battery_idle_protection` row (default **on**: the rule makes
/// the protection the norm, the off switch the exemption); whichever
/// process-lifetime the scheduler has (it starts and stops with
/// activation), the wrapper reads this same bit — a settings flip needs
/// no restart, and the predicate never touches SQLite per judgment.
#[derive(Debug)]
pub struct BatteryIdleGuard {
    flag: Arc<AtomicBool>,
}

impl BatteryIdleGuard {
    /// A guard answering `enabled`.
    pub fn new(enabled: bool) -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(enabled)),
        }
    }

    /// The guard's current answer.
    pub fn enabled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    /// The live flip (the settings command's second half — the persist
    /// lands first there).
    pub fn set_enabled(&self, enabled: bool) {
        self.flag.store(enabled, Ordering::Release);
    }

    /// The share the predicate wrapper reads.
    pub fn share(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }
}

impl Default for BatteryIdleGuard {
    fn default() -> Self {
        // The rule's default: the protection is on (可配置关闭 — the
        // exemption is the switch, not the norm).
        Self::new(true)
    }
}

/// The Shell's hold on the running scheduler and its activation monitor.
/// Managed as Tauri state; empty while no scheduler runs.
#[derive(Default)]
pub struct SchedulerSlot {
    running: Mutex<Running>,
}

/// What the slot holds while a scheduler runs.
#[derive(Default)]
struct Running {
    scheduler: Option<SchedulerHandle>,
    monitor: Option<tokio::task::JoinHandle<()>>,
    /// The load-shrink monitor (T 4.7 / TSK-13): started and stopped with
    /// the scheduler — its handle's [`load_shrink::stop`] restores a
    /// shrunk run gate to the configured limit on the way down.
    shrink: Option<load_shrink::MonitorHandle>,
}

impl SchedulerSlot {
    /// Runs one update under the slot's lock. The slot is managed by the
    /// app wiring before any command runs; a harness that did not
    /// manage one gets it here.
    fn update<R: Runtime, T>(
        app: &tauri::AppHandle<R>,
        update: impl FnOnce(&mut Running) -> T,
    ) -> T {
        if app.try_state::<SchedulerSlot>().is_none() {
            app.manage(SchedulerSlot::default());
        }
        let slot = app.state::<SchedulerSlot>();
        let mut running = slot.running.lock().expect("the scheduler slot lock");
        update(&mut running)
    }
}

/// Whether a scheduler is running in this process.
pub fn scheduler_running<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    if app.try_state::<SchedulerSlot>().is_none() {
        return false;
    }
    SchedulerSlot::update(app, |running| running.scheduler.is_some())
}

/// Whether the load-shrink monitor is running (T 4.7): it exists exactly
/// while the scheduler does — started by [`ensure_started`], stopped by
/// [`stop_scheduler`].
pub fn shrink_monitor_running<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    if app.try_state::<SchedulerSlot>().is_none() {
        return false;
    }
    SchedulerSlot::update(app, |running| running.shrink.is_some())
}

/// Wakes the running scheduler for an immediate re-evaluation (the
/// schedule-mutating commands' kick): the loop's next pass re-derives
/// the touched task's `next_run_at` at once. A no-op while no scheduler
/// runs — unactivated, the projections stay as the store wrote them.
pub fn kick_scheduler<R: Runtime>(app: &tauri::AppHandle<R>) {
    if app.try_state::<SchedulerSlot>().is_none() {
        return;
    }
    SchedulerSlot::update(app, |running| {
        if let Some(scheduler) = running.scheduler.as_ref() {
            scheduler.kick();
        }
    });
}

/// Starts the scheduler unless one is already running, and announces
/// startup complete (TSK-06's catch-up grace). Answers whether a
/// scheduler was started.
///
/// Idempotent: with a scheduler already running this does nothing, so an
/// activation entered while the device is already activated never starts
/// a second one. Must be awaited inside the async runtime (the scheduler
/// and the idle sampler spawn their tasks there) — the startup wiring
/// enters it with `tauri::async_runtime::block_on`, the activation
/// command is already inside it.
pub async fn ensure_started<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    ensure_started_with(app, ACTIVATION_RECHECK_INTERVAL).await
}

/// [`ensure_started`] with the monitor's re-check interval as a
/// parameter — the test seam for the expiry path.
pub async fn ensure_started_with<R: Runtime>(
    app: &tauri::AppHandle<R>,
    recheck_interval: Duration,
) -> bool {
    if scheduler_running(app) {
        return false;
    }
    let (Some(engine), Some(tasks)) = (
        app.try_state::<Arc<WorkEngine>>(),
        app.try_state::<Arc<TaskModelStore>>(),
    ) else {
        tracing::error!("the scheduler cannot start: the engine or the task store is not managed");
        return false;
    };
    let engine = Arc::clone(engine.inner());
    let breakers = Arc::clone(engine.breakers());
    // T 4.7 (TSK-13): one shared Phase 3 source feeds both consumers —
    // the idle judge (the idle triggers' window mean) and the
    // load-shrink monitor (the run gate's point samples). One sampling
    // stack, never a second one; both stop with the scheduler.
    let source: Arc<dyn IdleSource> = Arc::new(OsIdleSource::new());
    let judge = IdleJudge::start(Arc::clone(&source));
    let shrink = load_shrink::start(app, Arc::clone(&engine.gate), source);
    // T B2-02 (TSK-10): the idle judge goes in battery-aware — the idle
    // gate's third conjunct (idle && !(on battery while the protection is
    // enabled)), transparent to the scheduler's single idle-judgment
    // point. The enable bit is the managed guard's share (initialized
    // from the persisted row at engine assembly, live-flipped by the
    // settings command — no restart, never a per-judgment SQLite read);
    // a harness that manages no guard gets the default here (protection
    // on) and its flips land on the managed one from then on.
    if app.try_state::<BatteryIdleGuard>().is_none() {
        app.manage(BatteryIdleGuard::default());
    }
    let guard = app.state::<BatteryIdleGuard>();
    let idle: Arc<dyn IdlePredicate> = Arc::new(BatteryAwareIdle::new(
        judge,
        system_power_source(),
        guard.share(),
    ));
    let handle = Scheduler::new(
        engine,
        Arc::clone(tasks.inner()),
        Arc::new(TokioScheduleClock::new()),
        idle,
        Some(breakers),
        SchedulerConfig::default(),
    )
    .start();
    handle.mark_startup_complete();
    let monitor = spawn_monitor(app.clone(), recheck_interval);
    // A second starter that raced past the check above finds the slot
    // taken here and its own scheduler is stopped again.
    let started = SchedulerSlot::update(app, |running| {
        if running.scheduler.is_some() {
            return false;
        }
        if let Some(previous) = running.monitor.take() {
            previous.abort();
        }
        running.scheduler = Some(handle.clone());
        running.monitor = Some(monitor);
        running.shrink = Some(shrink);
        true
    });
    if !started {
        handle.stop();
        return false;
    }
    tracing::info!("the scheduler started: activation is in force");
    true
}

/// Stops the running scheduler and clears the cooldown overrides it
/// published. Answers whether a scheduler was running.
///
/// In-flight evaluations finish and runs that already started run to
/// their terminals — the scheduler never aborts work; only new scheduled
/// triggers cease. The load-shrink monitor (T 4.7) stops with it: its
/// own loop restores a shrunk run gate to the configured limit and
/// clears its tray mark (the monitor owns its cleanup — the stop here
/// only wakes it).
pub fn stop_scheduler<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    if app.try_state::<SchedulerSlot>().is_none() {
        return false;
    }
    let stopped = SchedulerSlot::update(app, |running| {
        let handle = running.scheduler.take()?;
        handle.stop();
        if let Some(shrink) = running.shrink.take() {
            load_shrink::stop(shrink);
        }
        if let Some(monitor) = running.monitor.take() {
            monitor.abort();
        }
        Some(())
    });
    if stopped.is_none() {
        return false;
    }
    // The scheduler published one scheduling period as the cooldown of
    // every platform with a scheduled task. Left in place, a user back
    // on the standard edition would wait a whole period after one trip
    // instead of the default ten minutes.
    if let Some(engine) = app.try_state::<Arc<WorkEngine>>() {
        engine.breakers().set_cooldown_overrides(HashMap::new());
    }
    tracing::info!("the scheduler stopped: activation is no longer in force");
    true
}

/// One re-check of the activation state: when it is no longer in force
/// and a scheduler is running, stops it and tells the UI. Answers
/// whether the scheduler was stopped.
pub fn recheck_activation<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let Some(service) = app.try_state::<Arc<ActivationService>>() else {
        return false;
    };
    if service.is_activated() || !scheduler_running(app) {
        return false;
    }
    if !stop_scheduler(app) {
        return false;
    }
    announce(app, &service.status());
    true
}

/// Tells the UI the activation state changed.
pub fn announce<R: Runtime>(app: &tauri::AppHandle<R>, status: &ActivationStatus) {
    let _ = app.emit(ACTIVATION_CHANGED_EVENT, status);
}

/// The periodic re-check: every `interval`, judge the activation against
/// the wall clock; stop the scheduler on the first re-check that finds it
/// no longer in force, then end.
fn spawn_monitor<R: Runtime>(
    app: tauri::AppHandle<R>,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The first tick completes immediately; the scheduler was just
        // started on an in-force activation, so it carries no information.
        tick.tick().await;
        loop {
            tick.tick().await;
            if recheck_activation(&app) {
                break;
            }
        }
    })
}
