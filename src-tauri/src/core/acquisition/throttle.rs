//! The acquisition engine's risk-control surfaces (T 2.3): the global
//! concurrency gate (TSK-05), the platform backoff ladder (TSK-11), and
//! the platform circuit breaker (TSK-12) — one home for the whole
//! "让下载静默" self-healing vocabulary, so no adapter ever learns about
//! backoff (the phase constraint: 退避/熔断状态集中在采集引擎).
//!
//! # The three pieces
//!
//! * [`ConcurrencyGate`] — the global cross-task run bound (TSK-05:
//!   default 3, range 1–8, runtime-adjustable without restart). A run's
//!   executor parks on the gate **before** `queued → running`, so the
//!   task-model's own comment ("T 2.3 的 Semaphore 让这里出现真正的
//!   等待") becomes true: the `queued` state finally means "waiting for
//!   the gate". Adjustment is immediate: growing calls
//!   `Semaphore::add_permits` (waking parked executors at once);
//!   shrinking calls `Semaphore::forget_permits` for the permits that
//!   are free and reclaims the rest from *finishing* runs (a run's
//!   [`GatePermit`] drop hands the permit to the reclaimer inside the
//!   gate's state lock — the T 2.3 review's TOCTOU sealed) — in-flight
//!   runs are never killed, new runs queue at the new limit from the
//!   next instant.
//! * [`backoff_wait`] — the TSK-11 ladder: a platform's *n*-th
//!   consecutive retryable failure waits `1s→2s→5s→…` capped at 10
//!   minutes. The "…" is read as the 1-2-5 decade series (1, 2, 5,
//!   10, 20, 50, 100, 200, 500 seconds, then the 600s cap) — the only
//!   series that both starts 1s→2s→5s and terminates at a clean 10-minute
//!   ceiling (ASSUMPTION: the spec's "…" is the 1-2-5-per-decade ladder;
//!   the 10-minute cap is explicit). A server-sent `retry_after` hint
//!   still takes precedence over the ladder value (T 2.2's rule, kept
//!   verbatim — the server's own counsel outranks our floor), and is
//!   honored uncapped.
//! * [`PlatformBreakers`] — the TSK-12 circuit per platform: three
//!   consecutive backoffs open the circuit (fetches refuse fast, runs
//!   block run-level with the `rate_limited` presentation code), the
//!   cooldown elapses into half-open, and **one single-flight probe
//!   decides** — the first check past the deadline claims the recovery
//!   slot, concurrent checks are refused until the probe's outcome
//!   lands (success closes and resets, a retryable failure re-opens
//!   with a fresh cooldown). Other platforms never consult the tripped
//!   entry (隔离: 熔断只影响单平台). The cooldown itself is
//!   scheduler-bound since T 3.6 (挂账 1): a platform with an active
//!   scheduled task rests for one scheduling period of its most
//!   frequent such task, manual-only platforms keep the fixed
//!   [`BREAKER_COOLDOWN`] window (see its docs).
//!
//! # Scope boundaries (documented per the task's 边界清单)
//!
//! * **What counts as a 退避**: every *retryable* page-fetch failure
//!   (the ERR-01 bucket — network, rate-limited, sign failure, a
//!   transport-failed short link) advances the ladder and the breaker's
//!   consecutive count; a successful fetch resets both. A platform that
//!   is failing consecutively is throttled as a platform, whatever the
//!   failure kind (ASSUMPTION: TSK-11's "403/429" names the archetype,
//!   not an exclusive filter — the T 2.2 wait-retry loop it layers on
//!   already treated the whole retryable bucket as one family, and the
//!   breaker is a platform-health gate).
//! * **What the breaker pauses**: *listing page fetches* (the walk's
//!   pulls — the only unbounded source of platform requests). Items
//!   already discovered by a fetched page complete their execution; the
//!   item-level auto-backoff loop (ERR-01 item auto-retry) is
//!   deliberately not added — the item retry primitive
//!   ([`crate::core::acquisition::task`] `retry_item`) remains the item
//!   path's recovery. The J2-E2 visibility probe is a creation-time UI
//!   flow, not a run — it does not consult the breaker.
//! * **Where the state lives**: process-memory only. A restart starts
//!   every circuit closed and every ladder at step zero (the persisted
//!   task model is untouched; a fresh process re-probes the platform).
//!
//! # The rate_limited presentation (the documented design)
//!
//! TSK-12's "Run 标记 rate_limited" is realized **without new Run-state
//! edges** (the state-machine table is not extended — the exhaustive
//! transition tests stay authoritative):
//!
//! * non-terminal: the hub publishes a [`WorkStatus::BackingOff`]
//!   snapshot (`backing_off{platform, remaining_secs}`) on the
//!   `run_progress` channel while a run waits out a backoff — the J2-E
//!   data face ("平台限流，自动退避中…预计 mm:ss"); the remaining
//!   seconds are the payload T 2.7 renders.
//! * terminal: a breaker-refused or backoff-exhausted run blocks through
//!   the existing run-level `failed` edge carrying `failure_code =
//!   rate_limited` — the same presentation vocabulary the page budget
//!   already used.
//!
//! All clock reads go through `tokio::time::Instant::now()` at the
//! shell boundary and are passed explicitly into the pure core, so the
//! state machine itself is table-testable without any clock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

use crate::storage::settings::SettingsStore;

// ---------------------------------------------------------------------------
// Concurrency gate (TSK-05)
// ---------------------------------------------------------------------------

/// The default gate limit (TSK-05: Semaphore 默认 3).
pub const DEFAULT_CONCURRENCY: u32 = 3;

/// The gate's inclusive lower bound (TSK-05: 范围 1–8).
pub const MIN_CONCURRENCY: u32 = 1;

/// The gate's inclusive upper bound (TSK-05: 范围 1–8).
pub const MAX_CONCURRENCY: u32 = 8;

/// The settings key the gate's limit persists under (TSK-05: 设置页可调,
/// stored through the same key-value `settings` table the other knobs
/// use; the settings page's download section edits it through the
/// dedicated `set_concurrency_limit` / `get_concurrency_limit` commands
/// since T U.15).
pub const CONCURRENCY_SETTING_KEY: &str = "download.concurrency";

/// The value is not a legal gate limit (TSK-05's 1–8 range).
#[derive(Debug, thiserror::Error)]
#[error("the concurrency limit {requested} is outside the legal range {MIN_CONCURRENCY}..={MAX_CONCURRENCY}")]
pub struct InvalidConcurrency {
    /// The rejected value.
    pub requested: u32,
}

/// Validates a gate limit against TSK-05's 1–8 range (the single
/// authority the engine's setter and the IPC command share).
pub fn validate_concurrency(limit: u32) -> Result<(), InvalidConcurrency> {
    if (MIN_CONCURRENCY..=MAX_CONCURRENCY).contains(&limit) {
        Ok(())
    } else {
        Err(InvalidConcurrency { requested: limit })
    }
}

/// The gate's adjustable bookkeeping: the configured limit, the count
/// of permits still to reclaim from finishing runs after a shrink, and
/// the global pause mode bit (U16-A1 / TODO-B2-01). Invariants: permits
/// in circulation = `limit + reclaim`, so `reclaim == 0` means the
/// semaphore alone already bounds the runs; while `paused` the limit's
/// contribution is temporarily zero (circulation == `reclaim`) — every
/// free permit was forgotten at pause time and every permit an
/// in-flight run returns is intercepted by the reclaimer, so the pause
/// reuses the shrink math wholesale and `acquire` itself never changes.
#[derive(Debug)]
struct GateState {
    limit: u32,
    reclaim: u32,
    paused: bool,
}

/// The global run-concurrency gate (TSK-05): a tokio semaphore wrapper
/// whose limit moves at runtime — growth feeds `add_permits` (parked
/// executors wake immediately), shrinkage drains free permits via
/// `forget_permits` and reclaims the rest from runs as they finish
/// (in-flight runs are never disturbed). All locking is a short
/// uncontended `std` mutex never held across an await.
pub struct ConcurrencyGate {
    semaphore: Arc<Semaphore>,
    state: Mutex<GateState>,
}

impl ConcurrencyGate {
    /// A gate admitting `limit` concurrent runs. The constructor trusts
    /// the caller's limit ([`validate_concurrency`] is the range
    /// authority); the engine constructs with [`DEFAULT_CONCURRENCY`].
    pub fn new(limit: u32) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(limit as usize)),
            state: Mutex::new(GateState {
                limit,
                reclaim: 0,
                paused: false,
            }),
        }
    }

    /// The configured limit (not the momentarily free permit count).
    pub fn limit(&self) -> u32 {
        self.state.lock().expect("gate state lock").limit
    }

    /// Whether the gate is paused (U16-A1's status read — the tray
    /// label, the tooltip mark, and the scheduler's idle fire gate
    /// render from it).
    pub fn is_paused(&self) -> bool {
        self.state.lock().expect("gate state lock").paused
    }

    /// The global pause (U16-A1: 暂停 = 在闸排队的运行不启动，进行中不
    /// 中断): forgets every free permit and books the whole limit — the
    /// portion in flight included — as reclaim debt, the same math a
    /// shrink runs applied to the entire limit. From that instant the
    /// invariants make the pause hold by construction: the semaphore
    /// holds zero free permits (parked executors stay parked — nothing
    /// can wake them) and every permit an in-flight run returns is
    /// intercepted by the reclaimer inside the drop's state lock (the
    /// shrink's own interception), so a freed slot never wakes a parked
    /// executor. In-flight runs are never disturbed. Idempotent: a
    /// second `pause` while paused changes nothing.
    pub fn pause(&self) {
        let mut state = self.state.lock().expect("gate state lock");
        if state.paused {
            return;
        }
        // Available never exceeds the limit (every reclaim unit is
        // matched by a distinct in-flight permit, so free = limit +
        // reclaim − in-flight ≤ limit), so this forgets every free
        // permit exactly.
        let removed = self.semaphore.forget_permits(state.limit as usize) as u32;
        state.reclaim += state.limit - removed;
        state.paused = true;
    }

    /// Lifts the global pause: settles by the **configured** limit —
    /// growth math from an effective limit of 0 to `limit` (a resize
    /// that landed while paused already moved the bookkeeping limit): a
    /// pending reclaim consumes the growth without touching the
    /// semaphore, only the surplus adds permits, waking the parked
    /// executors at once (the tokio semaphore's own wake order —
    /// FIFO-approximate, deliberately not a contract). Idempotent.
    pub fn unpause(&self) {
        let mut state = self.state.lock().expect("gate state lock");
        if !state.paused {
            return;
        }
        state.paused = false;
        let growth = state.limit;
        let cancelled = growth.min(state.reclaim);
        state.reclaim -= cancelled;
        let added = growth - cancelled;
        if added > 0 {
            self.semaphore.add_permits(added as usize);
        }
    }

    /// Admits one run, parking while the gate is full. The permit is
    /// held for the run's whole execution body; dropping it returns the
    /// slot (or hands it to a pending shrink's reclaimer).
    pub async fn acquire(self: &Arc<Self>) -> GatePermit {
        let permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("the gate's semaphore is never closed");
        GatePermit {
            gate: Arc::clone(self),
            permit: Some(permit),
        }
    }

    /// Moves the limit. Growing wakes parked executors at once; a
    /// shrink never kills in-flight runs — free permits vanish
    /// immediately ([`Semaphore::forget_permits`]) and the remainder is
    /// reclaimed from runs as they finish, so a new run queues at the
    /// new limit from the next instant. The semaphore is never closed,
    /// so `acquire` cannot fail.
    pub fn resize(&self, new_limit: u32) {
        let mut state = self.state.lock().expect("gate state lock");
        if state.paused {
            // Bookkeeping only (U16-A1's composition discipline): a
            // resize landing while paused — a TSK-13 shrink or restore,
            // a user edit on the settings page — moves the configured
            // limit and nothing else. No permits are forgotten (the
            // pause already forgot every free one) and none are ever
            // added (that would unpause through the back door); the
            // [`Self::unpause`] settlement applies the new limit.
            state.limit = new_limit;
            return;
        }
        if new_limit == state.limit {
            return;
        }
        if new_limit > state.limit {
            let growth = new_limit - state.limit;
            // A pending reclaim shrinks first: cancelling it consumes
            // the growth without touching the semaphore (circulation
            // simply stays put); only the surplus adds permits.
            let cancelled = growth.min(state.reclaim);
            state.reclaim -= cancelled;
            let added = growth - cancelled;
            if added > 0 {
                self.semaphore.add_permits(added as usize);
            }
        } else {
            let reduction = state.limit - new_limit;
            // Drain what is free right now; the rest is owed by runs in
            // flight (their permits return through the GatePermit drop
            // interception below, never back to the semaphore).
            let removed = self.semaphore.forget_permits(reduction as usize) as u32;
            state.reclaim += reduction - removed;
        }
        state.limit = new_limit;
    }
}

/// One admitted run's gate slot. Dropping it returns the permit to the
/// semaphore — unless a shrink is still reclaiming, in which case the
/// permit leaves circulation instead (the shrink's remainder).
#[must_use = "dropping the permit releases the run's gate slot"]
pub struct GatePermit {
    gate: Arc<ConcurrencyGate>,
    permit: Option<OwnedSemaphorePermit>,
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        let Some(permit) = self.permit.take() else {
            return;
        };
        // The permit is returned (or forgotten) *inside* the state lock:
        // a concurrent `resize`'s `forget_permits` accounting can never
        // land between this decision and the actual return. The T 2.3
        // review's TOCTOU (挂账 3): when the permit returned after the
        // lock was released, a shrink running in that window counted
        // the still-held permit as in-circulation, then the late return
        // woke a new executor anyway — over-admitting the gate by one
        // run. Returning under the lock makes the reclaim decision and
        // the semaphore's own state one atomic step.
        let mut state = self.gate.state.lock().expect("gate state lock");
        if state.reclaim > 0 {
            // A shrink is waiting on this slot: the permit leaves
            // circulation (forgotten) rather than waking a new run.
            state.reclaim -= 1;
            permit.forget();
        } else {
            // Held while the lock is taken: the return and the resize
            // accountings serialize. Dropping the permit here wakes the
            // next parked executor (scheduling it — no lock is taken on
            // the wake path), so holding the gate lock across it is
            // safe.
            drop(permit);
        }
    }
}

/// Reads the persisted gate limit (TSK-05's 设置页可调 value): a missing
/// key answers `None` (the caller keeps the default 3); a stored value
/// outside 1–8, or an unreadable row, also answers `None` — a damaged
/// settings row must not take the engine down (the same tolerance
/// `SettingsOptionsSource` applies to corrupted rows).
pub fn persisted_limit(store: &SettingsStore) -> Option<u32> {
    let stored = store.get_i64(CONCURRENCY_SETTING_KEY).ok()??;
    let limit = u32::try_from(stored).ok()?;
    // Range-validated so the engine's setter cannot fail on a stored
    // value; out-of-range rows are ignored (the default stands).
    validate_concurrency(limit).ok()?;
    Some(limit)
}

/// The settings key the global pause bit persists under (U16-A1 / B2:
/// 重启后保持暂停 — `"1"` = paused, `"0"`/absent = running; the key
/// rides the same `download.*` namespace the concurrency limit does,
/// written through the typed `set_setting_bool` face).
pub const PAUSED_SETTING_KEY: &str = "download.paused";

/// Reads the persisted pause bit: a missing key answers `None` (the
/// documented default is running); a stored `"1"`/`"0"` round-trips; an
/// unreadable or corrupted row also answers `None` — the same tolerance
/// [`persisted_limit`] applies, with the same failure direction: the
/// documented default (running), never a damaged-row surprise.
pub fn persisted_paused(store: &SettingsStore) -> Option<bool> {
    store.get_bool(PAUSED_SETTING_KEY).ok()?
}

// ---------------------------------------------------------------------------
// The backoff ladder (TSK-11)
// ---------------------------------------------------------------------------

/// The TSK-11 wait for the *n*-th consecutive retryable failure:
/// `1s→2s→5s→…` capped at [`BACKOFF_CAP`]. The series is the 1-2-5
/// decade ladder (1, 2, 5, 10, 20, 50, 100, 200, 500 seconds); the
/// tenth step and every step after it wait the cap.
pub fn backoff_wait(consecutive: u32) -> Duration {
    const SECONDS: [u64; 9] = [1, 2, 5, 10, 20, 50, 100, 200, 500];
    let seconds = SECONDS
        .get(consecutive.saturating_sub(1) as usize)
        .copied()
        .unwrap_or(BACKOFF_CAP.as_secs());
    Duration::from_secs(seconds)
}

/// The ladder's ceiling (TSK-11: 上限 10 分钟).
pub const BACKOFF_CAP: Duration = Duration::from_secs(600);

// ---------------------------------------------------------------------------
// The platform breaker (TSK-12)
// ---------------------------------------------------------------------------

/// Consecutive backoffs that open a circuit (TSK-12: 同一平台连续 3 次
/// 退避后熔断).
pub const BREAKER_THRESHOLD: u32 = 3;

/// The **fallback** open-circuit cooldown for platforms carrying no
/// scheduler binding (TSK-12: 下一个调度周期自动恢复).
///
/// T 3.6 (挂账 1) landed the binding the spec names: the scheduler
/// publishes a per-platform override through
/// [`PlatformBreakers::set_cooldown_overrides`] equal to **one
/// scheduling period** of the platform's most frequent *active*
/// scheduled task (an `Interval` task's interval, an `Idle` task's
/// min_gap) — the circuit then rests for at most one scheduling cycle
/// before its half-open probe, which is the "next scheduling period
/// recovery" reading. Platforms with only manual tasks have no
/// scheduling period to bind, so this fixed window remains their
/// correct reading — the M2-era one (TSK-11's 10-minute horizon, short
/// enough to re-probe within a session, long enough to actually rest).
/// The binding is read at **trip time**: an override published after a
/// circuit opened does not retroactively move that circuit's deadline.
pub const BREAKER_COOLDOWN: Duration = Duration::from_secs(600);

/// One platform's circuit state (the pure half — every method takes
/// the clock and the cooldown as parameters, so the table-driven tests
/// need no clock).
#[derive(Debug, Clone, PartialEq, Eq)]
enum CircuitState {
    /// Fetches allowed; the consecutive-backoff counter is live.
    Closed,
    /// Fetches refused until the cooldown elapses.
    Open {
        /// The instant recovery probing becomes allowed.
        until: Instant,
    },
    /// The cooldown elapsed; the recovery probe window. **Single-flight
    /// (T 2.3 挂账 2, tightened with T 3.6)**: exactly one probe may be
    /// in flight — the first `check` past the deadline claims the slot,
    /// and every other concurrent check is `Refused` until the probe's
    /// outcome lands (`record_success` closes, a retryable
    /// `record_failure` re-opens with a fresh cooldown). In the
    /// scheduler's world several runs can fetch the same platform at
    /// once, and an unbounded probe window would fan the recovery into
    /// a burst — the single flight converges them to one probe, the
    /// rest failing fast with the same `rate_limited` presentation an
    /// open circuit uses.
    ///
    /// The probe slot is held until an outcome is recorded — and the
    /// engine's contract is now enforced at every recording site
    /// (T 3.6 交叉审查 MAJOR-1): the listing walk's final arm records
    /// too, so a probe whose first answer is a *terminal* error (login
    /// expiry, a dead target — the platform answered, 不是风控) closes
    /// the circuit through `record_success`, and an exhausted-budget
    /// failure records its last 退避. The one accepted residual: an
    /// adapter that **panics** mid-probe wedges the slot until process
    /// restart — a panic is a contract violation to fix, not a state
    /// to design around, and the breaker state is process-memory (a
    /// restart starts every circuit closed). A probe-claim deadline is
    /// the future hardening pass if a real adapter ever needs it.
    HalfOpen {
        /// Whether the recovery probe is currently in flight.
        probe_in_flight: bool,
    },
}

/// Whether a fetch may go out right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The fetch may proceed (and exactly one outcome must be
    /// recorded for it — `record_success` or `record_failure`; the
    /// listing walk also routes a *terminal* answer through
    /// `record_success`, which closes a half-open probe: the platform
    /// reached us, 不是风控).
    Allowed,
    /// The platform's circuit is open — the caller fails fast without
    /// contacting the platform (TSK-12: 暂停该平台所有拉取).
    Refused,
}

/// What one recorded retryable failure produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffDirective {
    /// How long to wait before the next attempt: the server's hint
    /// when it sent one, else the ladder step for this failure.
    pub wait: Duration,
    /// Whether this failure opened (or re-opened) the circuit.
    pub opened: bool,
}

/// One platform's throttle state: the ladder position (consecutive
/// backoffs) and the circuit. The type is private to this module; the
/// engine holds [`PlatformBreakers`], the per-platform map.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlatformCircuit {
    consecutive_backoffs: u32,
    state: CircuitState,
}

impl Default for PlatformCircuit {
    fn default() -> Self {
        Self {
            consecutive_backoffs: 0,
            state: CircuitState::Closed,
        }
    }
}

impl PlatformCircuit {
    /// The gate check before every page fetch. `Open` past its deadline
    /// becomes `HalfOpen` and the transitioning check itself claims the
    /// recovery probe (single-flight: concurrent checks are refused
    /// until this probe's outcome is recorded).
    fn check(&mut self, now: Instant) -> Access {
        match self.state {
            CircuitState::Closed => Access::Allowed,
            CircuitState::Open { until } if now < until => Access::Refused,
            CircuitState::Open { .. } => {
                self.state = CircuitState::HalfOpen {
                    probe_in_flight: true,
                };
                Access::Allowed
            }
            CircuitState::HalfOpen { probe_in_flight } => {
                if probe_in_flight {
                    // 挂账 2: the recovery probe is already out — this
                    // concurrent caller fails fast instead of joining
                    // the probe burst.
                    Access::Refused
                } else {
                    self.state = CircuitState::HalfOpen {
                        probe_in_flight: true,
                    };
                    Access::Allowed
                }
            }
        }
    }

    /// A fetch succeeded: the ladder resets and the circuit closes
    /// (from any state — a half-open probe that succeeds closes it,
    /// releasing the single-flight slot).
    fn record_success(&mut self) {
        self.consecutive_backoffs = 0;
        self.state = CircuitState::Closed;
    }

    /// A fetch failed retryably: the ladder advances (one more 退避),
    /// and the failure counts toward (or re-arms) the circuit. The
    /// cooldown the caller passes is the platform's effective one —
    /// the scheduler's binding when published, else the default.
    fn record_failure(
        &mut self,
        now: Instant,
        hint: Option<Duration>,
        cooldown: Duration,
    ) -> BackoffDirective {
        self.consecutive_backoffs = self.consecutive_backoffs.saturating_add(1);
        let wait = hint.unwrap_or_else(|| backoff_wait(self.consecutive_backoffs));
        let opened = match self.state {
            CircuitState::Closed => {
                let trips = self.consecutive_backoffs >= BREAKER_THRESHOLD;
                if trips {
                    self.state = CircuitState::Open {
                        until: now + cooldown,
                    };
                }
                trips
            }
            // A failed half-open probe re-opens the circuit with a
            // fresh cooldown (下周期再试) — the single-flight slot is
            // implicitly released by leaving HalfOpen.
            CircuitState::HalfOpen { .. } => {
                self.state = CircuitState::Open {
                    until: now + cooldown,
                };
                true
            }
            // Unreachable through the shell (failures are recorded only
            // for allowed fetches); kept total for the table tests.
            CircuitState::Open { .. } => false,
        };
        BackoffDirective { wait, opened }
    }
}

/// One platform's breaker entry: its circuit plus the cooldown the
/// scheduler bound to it (挂账 1 — the T 3.6 binding of TSK-12's
/// "下一个调度周期" to the platform's shortest active scheduled trigger
/// period; `None` keeps the default [`BREAKER_COOLDOWN`] window).
#[derive(Debug, Clone, Default)]
struct PlatformEntry {
    circuit: PlatformCircuit,
    cooldown: Option<Duration>,
}

impl PlatformEntry {
    /// The cooldown a trip on this platform rests for.
    fn effective_cooldown(&self) -> Duration {
        self.cooldown.unwrap_or(BREAKER_COOLDOWN)
    }
}

/// The engine's per-platform breaker map (TSK-12): every listing walk
/// consults and reports through this one shared table — the state is
/// engine-global, so a circuit tripped by one run pauses the platform
/// for every other run, while other platforms' entries are never
/// consulted (其他平台不受影响). All methods take the platform key (the
/// adapter registry's stable id string) and lock a short uncontended
/// `std` mutex; nothing awaits while held.
///
/// T 3.6 (挂账 1): the scheduler publishes per-platform cooldown
/// bindings through [`Self::set_cooldown_overrides`] on every
/// evaluation pass — see [`BREAKER_COOLDOWN`]'s docs for the binding
/// rationale.
#[derive(Default)]
pub struct PlatformBreakers {
    entries: Mutex<HashMap<String, PlatformEntry>>,
}

impl PlatformBreakers {
    /// The gate check before one page fetch on `platform`.
    pub fn check(&self, platform: &str) -> Access {
        let mut entries = self.entries.lock().expect("breaker table lock");
        entries
            .entry(platform.to_owned())
            .or_default()
            .circuit
            .check(Instant::now())
    }

    /// Records one successful fetch on `platform` (ladder reset,
    /// circuit closed — and the half-open single-flight slot released).
    pub fn record_success(&self, platform: &str) {
        let mut entries = self.entries.lock().expect("breaker table lock");
        entries
            .entry(platform.to_owned())
            .or_default()
            .circuit
            .record_success();
    }

    /// Records one retryable failure on `platform`, returning the wait
    /// directive for the retrying caller (hint or ladder step) and
    /// whether the circuit opened. A trip rests for the platform's
    /// effective cooldown — the scheduler's binding when one is
    /// published, else the default window.
    pub fn record_failure(&self, platform: &str, hint: Option<Duration>) -> BackoffDirective {
        let mut entries = self.entries.lock().expect("breaker table lock");
        let entry = entries.entry(platform.to_owned()).or_default();
        let cooldown = entry.effective_cooldown();
        entry.circuit.record_failure(Instant::now(), hint, cooldown)
    }

    /// Replaces the whole set of scheduler-bound cooldowns (挂账 1):
    /// every platform in `bindings` rests one scheduling period when it
    /// trips; every platform absent from the map reverts to the default
    /// window. Published wholesale so a disabled or edited scheduled
    /// task self-heals the binding on the scheduler's next pass — the
    /// map is a projection of the active scheduled tasks, never
    /// accumulated state. Existing circuits keep their states; the
    /// binding applies to trips from now on.
    pub fn set_cooldown_overrides(&self, bindings: HashMap<String, Duration>) {
        let mut entries = self.entries.lock().expect("breaker table lock");
        for entry in entries.values_mut() {
            entry.cooldown = None;
        }
        for (platform, cooldown) in bindings {
            entries.entry(platform).or_default().cooldown = Some(cooldown);
        }
    }

    /// The scheduler-bound cooldown for one platform, when a binding is
    /// published (inspection for the scheduler's tests and the future
    /// T 3.8 surfaces).
    pub fn cooldown_override(&self, platform: &str) -> Option<Duration> {
        self.entries
            .lock()
            .expect("breaker table lock")
            .get(platform)
            .and_then(|entry| entry.cooldown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    // -- the gate (TSK-05) ---------------------------------------------------

    /// The gate's range authority: 1..=8 legal, both bounds inclusive,
    /// 0 and 9 rejected carrying the requested value.
    #[test]
    fn concurrency_range_validation_table() {
        for legal in [1, 2, 3, 7, 8] {
            validate_concurrency(legal).expect("legal limit");
        }
        for rejected in [0, 9, 10, u32::MAX] {
            let error = validate_concurrency(rejected).expect_err("outside 1..=8");
            assert_eq!(error.requested, rejected);
        }
    }

    /// The gate's default: the spec's 3 (TSK-05), and the settings key
    /// the limit persists under.
    #[test]
    fn gate_defaults_to_the_spec_concurrency() {
        assert_eq!(DEFAULT_CONCURRENCY, 3);
        assert_eq!(ConcurrencyGate::new(DEFAULT_CONCURRENCY).limit(), 3);
    }

    /// The gate admits `limit` concurrent holders and parks the next
    /// one (the concurrency-injection core, without the engine): three
    /// acquires on a 2-gate land, the third parks, a released slot
    /// wakes it.
    #[tokio::test]
    async fn gate_bounds_and_queues_acquisitions() {
        let gate = Arc::new(ConcurrencyGate::new(2));
        let first = gate.acquire().await;
        let second = gate.acquire().await;
        // The gate is full: the third acquisition parks.
        let parked = gate.acquire();
        tokio::pin!(parked);
        // A bounded real-time wait proves it truly parked (no permit
        // leaked — a slot count above the limit would have let it in).
        let leaked = tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
            .await
            .is_ok();
        assert!(!leaked, "the third acquire must park behind a full gate");

        drop(second);
        let third = tokio::time::timeout(std::time::Duration::from_secs(1), parked)
            .await
            .expect("the released slot wakes the parked acquisition");
        drop(first);
        drop(third);
    }

    /// Growing the gate is immediate: a parked acquisition completes
    /// the moment `resize` runs (add_permits wakes it), without any
    /// slot being released.
    #[tokio::test]
    async fn gate_growth_wakes_parked_runs_immediately() {
        let gate = Arc::new(ConcurrencyGate::new(1));
        let holder = gate.acquire().await;
        let mut parked = Box::pin(gate.acquire());

        gate.resize(2);
        let admitted = tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
            .await
            .expect("the resize admitted the parked run at once");
        assert_eq!(gate.limit(), 2);
        drop(holder);
        drop(admitted);
    }

    /// Shrinking is immediate for *new* runs and never kills in-flight
    /// ones: 2→1 with both slots held, both holders keep running, a
    /// new acquisition parks; releasing one holder feeds the reclaimer
    /// (the new run still parks); releasing the other returns the slot
    /// and the new run proceeds.
    #[tokio::test]
    async fn gate_shrink_bounds_new_runs_without_killing_inflight() {
        let gate = Arc::new(ConcurrencyGate::new(2));
        let holder_a = gate.acquire().await;
        let holder_b = gate.acquire().await;
        gate.resize(1);

        let mut newcomer = Box::pin(gate.acquire());
        let still_parked =
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut newcomer)
                .await
                .is_err();
        assert!(still_parked, "the shrink immediately parks new runs");

        drop(holder_a);
        let still_parked =
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut newcomer)
                .await
                .is_err();
        assert!(
            still_parked,
            "the first release feeds the reclaimer, not a new run (limit 1, one still in flight)"
        );

        drop(holder_b);
        let admitted = tokio::time::timeout(std::time::Duration::from_secs(1), newcomer)
            .await
            .expect("the last release returns the slot to the queued run");
        assert_eq!(gate.limit(), 1);
        drop(admitted);
    }

    /// A shrink followed by a growth back cancels the pending reclaim
    /// instead of stacking: 3→1→3 with the middle permit reclaimed,
    /// the final state admits three runs again.
    #[tokio::test]
    async fn gate_shrink_then_regrow_cancels_the_reclaim() {
        let gate = Arc::new(ConcurrencyGate::new(3));
        let holder = gate.acquire().await;
        // Two free permits get forgotten by the shrink.
        gate.resize(1);
        // Growing back: the growth cancels nothing (no reclaim pending
        // — the forgotten permits were free), and re-adds two slots.
        gate.resize(3);
        let second = tokio::time::timeout(std::time::Duration::from_millis(50), gate.acquire())
            .await
            .expect("re-grown slots admit runs");
        let third = tokio::time::timeout(std::time::Duration::from_millis(50), gate.acquire())
            .await
            .expect("the third slot is back");
        drop(holder);
        drop(second);
        drop(third);
    }

    /// The persisted-limit reader: missing key → None (default stands);
    /// legal stored values round-trip; out-of-range, negative, and
    /// corrupted rows fall back to None.
    #[test]
    fn persisted_limit_tolerates_missing_and_bad_rows() {
        let store = SettingsStore::open_in_memory().expect("in-memory settings");
        assert_eq!(persisted_limit(&store), None, "fresh store → the default");

        for legal in [1, 3, 8] {
            store
                .set_i64(CONCURRENCY_SETTING_KEY, i64::from(legal))
                .expect("store the limit");
            assert_eq!(persisted_limit(&store), Some(legal));
        }
        for bad in [0, 9, -1] {
            store
                .set_i64(CONCURRENCY_SETTING_KEY, bad)
                .expect("store the bad limit");
            assert_eq!(persisted_limit(&store), None, "{bad} is not a gate limit");
        }
        store
            .set_string(CONCURRENCY_SETTING_KEY, "not-a-number")
            .expect("store a corrupted row");
        assert_eq!(persisted_limit(&store), None);
    }

    /// The persisted-pause reader: missing key → None (the documented
    /// default is running); `"1"`/`"0"` round-trip; a corrupted row
    /// falls back to None (running) — the same tolerance the limit
    /// reader applies, with the same failure direction.
    #[test]
    fn persisted_paused_tolerates_missing_and_bad_rows() {
        let store = SettingsStore::open_in_memory().expect("in-memory settings");
        assert_eq!(persisted_paused(&store), None, "fresh store → running");

        store
            .set_bool(PAUSED_SETTING_KEY, true)
            .expect("store the pause");
        assert_eq!(persisted_paused(&store), Some(true));
        store
            .set_bool(PAUSED_SETTING_KEY, false)
            .expect("store the resume");
        assert_eq!(persisted_paused(&store), Some(false));

        // A corrupted row (not "1"/"0") is a loud type-mismatch error
        // from the store; the reader tolerates it to the default.
        store
            .set_string(PAUSED_SETTING_KEY, "maybe")
            .expect("store a corrupted row");
        assert_eq!(
            persisted_paused(&store),
            None,
            "a damaged row means running"
        );
    }

    // -- the pause gate (U16-A1, TODO-B2-01) --------------------------------

    /// U16-A1's regression nail (the A2-i leak this design closes by
    /// construction): with the gate full and an executor already parked
    /// on `acquire`, a pause followed by an in-flight release must NOT
    /// wake the parked executor — the released permit is intercepted by
    /// the pause's reclaim debt inside the drop's state lock, never
    /// returned to the semaphore. 在闸排队的运行不启动.
    #[tokio::test]
    async fn pause_holds_parked_executors() {
        let gate = Arc::new(ConcurrencyGate::new(1));
        let holder = gate.acquire().await;
        let mut parked = Box::pin(gate.acquire());
        let still_parked = tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
            .await
            .is_err();
        assert!(still_parked, "the executor parks behind the full gate");

        gate.pause();
        assert!(gate.is_paused());
        // The in-flight run finishes: its permit feeds the reclaimer,
        // not the semaphore — the parked executor stays parked.
        drop(holder);
        let still_parked = tokio::time::timeout(std::time::Duration::from_millis(200), &mut parked)
            .await
            .is_err();
        assert!(
            still_parked,
            "the released permit must not wake the parked executor while paused"
        );
        // The pause drained every free permit: nothing is available.
        assert_eq!(gate.semaphore.available_permits(), 0);

        // The unpause wakes it at once (add_permits on the settle).
        gate.unpause();
        assert!(!gate.is_paused());
        let admitted = tokio::time::timeout(std::time::Duration::from_secs(1), parked)
            .await
            .expect("the unpause wakes the parked executor");
        drop(admitted);
    }

    /// The unpause settles to the configured limit: parked executors
    /// wake (FIFO-approximate — the tokio semaphore's own order, not a
    /// contract), and the quiescent accounting restores the
    /// circulation == limit + reclaim invariant exactly.
    #[tokio::test]
    async fn unpause_wakes_parked_in_fifo_approx() {
        let gate = Arc::new(ConcurrencyGate::new(2));
        // Two holders fill the gate so both newcomers park.
        let holder_a = gate.acquire().await;
        let holder_b = gate.acquire().await;
        let mut first_parked = Box::pin(gate.acquire());
        let mut second_parked = Box::pin(gate.acquire());
        // Both newcomers park behind the full gate.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut first_parked)
                .await
                .is_err(),
            "the first executor parks"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut second_parked)
                .await
                .is_err(),
            "the second executor parks"
        );

        gate.pause();
        drop(holder_a);
        drop(holder_b);
        gate.unpause();
        // The settle added the configured 2 permits (no debt stood —
        // both holders' permits were consumed into it): both parked
        // executors proceed.
        let first = tokio::time::timeout(std::time::Duration::from_secs(1), first_parked)
            .await
            .expect("the first parked executor wakes");
        let second = tokio::time::timeout(std::time::Duration::from_secs(1), second_parked)
            .await
            .expect("the second parked executor wakes");
        drop(first);
        drop(second);
        // Quiescent accounting: all permits returned, the semaphore
        // holds exactly the limit again.
        assert_eq!(gate.limit(), 2);
        assert_eq!(gate.semaphore.available_permits(), 2);
    }

    /// A resize landing while paused is bookkeeping only (the TSK-13
    /// and user-edit composition discipline): the configured limit
    /// moves, no permit is added (that would unpause through the back
    /// door), nothing is available, and the unpause settles by the
    /// **new** limit — whether the resize shrank or grew.
    #[tokio::test]
    async fn resize_while_paused_is_bookkeeping_only() {
        let gate = Arc::new(ConcurrencyGate::new(3));
        let holder = gate.acquire().await;
        let mut parked = Box::pin(gate.acquire());
        gate.pause();

        // A TSK-13-shaped shrink, then a user-shaped grow, then a
        // shrink again — all while paused.
        gate.resize(1);
        assert_eq!(gate.limit(), 1);
        gate.resize(5);
        assert_eq!(gate.limit(), 5);
        gate.resize(2);
        assert_eq!(gate.limit(), 2);
        assert!(
            gate.is_paused(),
            "a resize while paused must not lift the pause"
        );
        assert_eq!(
            gate.semaphore.available_permits(),
            0,
            "a resize while paused must not add permits"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
                .await
                .is_err(),
            "the parked executor stays parked through the resizes"
        );

        // The settle applies the new limit through the growth math:
        // growth 2 minus the debt the pause booked (1 — the holder's
        // in-flight permit) adds exactly one permit; the parked
        // executor takes it, nothing stays free.
        gate.unpause();
        let admitted = tokio::time::timeout(std::time::Duration::from_secs(1), parked)
            .await
            .expect("the unpause wakes the parked executor at the new limit");
        assert_eq!(
            gate.semaphore.available_permits(),
            0,
            "the settle added growth minus the pause debt; the parked executor took it"
        );
        drop(admitted);
        drop(holder);
        // With the holder's permit now returned (the debt consumed it
        // at the settle), the accounting settles: 2 free at limit 2.
        assert_eq!(gate.semaphore.available_permits(), 2);
    }

    /// A pause colliding with a pending shrink (reclaim > 0) mixes the
    /// debts through the existing growth math: the unpause cancels
    /// `min(limit, reclaim)` of the growth and adds only the surplus —
    /// the in-flight runs that owe both debts never over-admit.
    #[tokio::test]
    async fn pause_during_pending_reclaim_mixes_debts() {
        // Two in-flight runs on a 3-gate, shrunk to 1 while both hold:
        // reclaim 2, one free permit drained.
        let gate = Arc::new(ConcurrencyGate::new(3));
        let holder_a = gate.acquire().await;
        let holder_b = gate.acquire().await;
        gate.resize(1);
        let mut parked = Box::pin(gate.acquire());

        // The pause books the whole remaining limit as debt on top.
        gate.pause();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
                .await
                .is_err(),
            "the newcomer parks"
        );

        // The in-flight runs finish into the mixed debt.
        drop(holder_a);
        drop(holder_b);

        // The unpause settles by the growth math: growth = 1, the
        // pending reclaim (2 after the drops consumed it — the pause
        // added 1) cancels it whole, no permit is added… the parked
        // executor stays parked until the debt is spent.
        gate.unpause();
        assert_eq!(
            gate.semaphore.available_permits(),
            0,
            "the unpause spent its growth cancelling the reclaim debt"
        );

        // And the settle is exact from here: a second grow-and-unpause
        // cycle (resize while running, pause, unpause) admits the
        // parked executor at the grown limit.
        gate.resize(2);
        gate.pause();
        gate.unpause();
        let admitted = tokio::time::timeout(std::time::Duration::from_secs(1), parked)
            .await
            .expect("the parked executor wakes once the debts settle");
        assert_eq!(gate.semaphore.available_permits(), 1);
        drop(admitted);
        // Quiescent: the limit's permits are all back.
        assert_eq!(gate.semaphore.available_permits(), 2);
    }

    /// The accepted µs boundary (recorded, by design): a permit already
    /// in hand when the pause lands keeps running — the pause holds
    /// *new* starts, it never interrupts a permit that was acquired
    /// before it (the same in-flight boundary a resize has).
    #[tokio::test]
    async fn permit_in_hand_boundary_accepted() {
        let gate = Arc::new(ConcurrencyGate::new(2));
        // The permit is acquired (in hand, "running") before the pause.
        let in_hand = gate.acquire().await;
        gate.pause();
        // The in-hand permit survives the pause and releases normally
        // on drop — into the reclaimer (the debt), never the semaphore.
        drop(in_hand);
        assert_eq!(gate.semaphore.available_permits(), 0);
        // A newcomer still parks.
        let mut parked = Box::pin(gate.acquire());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut parked)
                .await
                .is_err(),
            "the pause holds the newcomer"
        );
        drop(parked);
    }

    // -- the ladder (TSK-11) -------------------------------------------------

    /// The TSK-11 ladder sequence and cap: 1s→2s→5s→… up the 1-2-5
    /// decades, every step at or beyond the tenth waiting the
    /// 10-minute ceiling. Zero (no failure yet) is not a wait the
    /// caller ever asks about, but saturates to the first step for
    /// safety.
    #[test]
    fn backoff_ladder_sequence_and_cap() {
        let expected: [Duration; 10] = [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(5),
            Duration::from_secs(10),
            Duration::from_secs(20),
            Duration::from_secs(50),
            Duration::from_secs(100),
            Duration::from_secs(200),
            Duration::from_secs(500),
            BACKOFF_CAP,
        ];
        for (index, want) in expected.iter().enumerate() {
            assert_eq!(backoff_wait(index as u32 + 1), *want, "step {}", index + 1);
        }
        // The cap holds forever after.
        for step in [11, 20, 100, u32::MAX] {
            assert_eq!(backoff_wait(step), BACKOFF_CAP, "step {step} is the cap");
        }
        assert_eq!(BACKOFF_CAP, Duration::from_secs(600));
    }

    // -- the breaker (TSK-12) ------------------------------------------------

    /// The breaker's transition table (表驱动): every (state, event)
    /// pair lands in the documented successor. The events are check /
    /// success / failure — the only inputs the engine ever sends.
    #[tokio::test(start_paused = true)]
    async fn breaker_transition_table() {
        let now = tokio::time::Instant::now();
        let cooldown_center = now + BREAKER_COOLDOWN;

        // Closed + success → closed, ladder reset.
        let mut circuit = failed_circuit(1, now);
        circuit.record_success();
        assert_eq!(circuit, PlatformCircuit::default());

        // Closed + failure below the threshold → closed, one more step.
        let mut circuit = PlatformCircuit::default();
        let directive = circuit.record_failure(now, None, BREAKER_COOLDOWN);
        assert_eq!(directive.wait, Duration::from_secs(1));
        assert!(!directive.opened);
        assert_eq!(circuit.state, CircuitState::Closed);

        // Closed + the threshold failure → open (until now + cooldown).
        // The fixture holds one failure short of the threshold, so the
        // recorded one is the third consecutive backoff — the very
        // failure that trips the breaker and prescribes the third
        // ladder wait.
        let mut circuit = failed_circuit(BREAKER_THRESHOLD - 1, now);
        let directive = circuit.record_failure(now, None, BREAKER_COOLDOWN);
        assert!(directive.opened);
        assert_eq!(directive.wait, Duration::from_secs(5));
        assert_eq!(
            circuit.state,
            CircuitState::Open {
                until: cooldown_center
            }
        );

        // Open + check before the deadline → refused, state unchanged.
        let mut circuit = open_circuit(now);
        assert_eq!(
            circuit.check(now + BREAKER_COOLDOWN - Duration::from_secs(1)),
            Access::Refused
        );
        assert_eq!(
            circuit.state,
            CircuitState::Open {
                until: cooldown_center
            }
        );

        // Open + check past the deadline → half-open, allowed — and the
        // transitioning check itself claims the single-flight probe.
        assert_eq!(circuit.check(cooldown_center), Access::Allowed);
        assert_eq!(
            circuit.state,
            CircuitState::HalfOpen {
                probe_in_flight: true
            }
        );

        // Half-open + a concurrent check while the probe is out →
        // refused (挂账 2: the probe window is single-flight; the
        // recovery burst converges to one probe).
        assert_eq!(circuit.check(cooldown_center), Access::Refused);
        assert_eq!(
            circuit.state,
            CircuitState::HalfOpen {
                probe_in_flight: true
            }
        );

        // Half-open + success (the probe's outcome) → closed and reset
        // (自动恢复) — the single-flight slot is released with it.
        circuit.record_success();
        assert_eq!(circuit, PlatformCircuit::default());
        assert_eq!(circuit.check(cooldown_center), Access::Allowed);

        // Half-open + a retryable failure (the probe failed) → re-opened
        // with a fresh cooldown (and the ladder advanced past the
        // threshold).
        let mut circuit = half_open_circuit(now);
        let directive = circuit.record_failure(cooldown_center, None, BREAKER_COOLDOWN);
        assert!(directive.opened);
        assert_eq!(
            circuit.state,
            CircuitState::Open {
                until: cooldown_center + BREAKER_COOLDOWN
            }
        );
        // The fresh cooldown is a full window from the probe failure.
        assert_eq!(circuit.consecutive_backoffs, BREAKER_THRESHOLD + 1);

        // Open + success (an outcome racing a check) → closed.
        let mut circuit = open_circuit(now);
        circuit.record_success();
        assert_eq!(circuit, PlatformCircuit::default());
    }

    /// The server hint outranks the ladder (T 2.2's rule, kept): a
    /// hinted failure waits the hint even at a high ladder position,
    /// and the cap never clips the server's own counsel.
    #[tokio::test(start_paused = true)]
    async fn breaker_failure_prefers_the_server_hint() {
        let now = tokio::time::Instant::now();
        let hint = Duration::from_millis(120);
        let mut circuit = PlatformCircuit::default();
        let directive = circuit.record_failure(now, Some(hint), BREAKER_COOLDOWN);
        assert_eq!(directive.wait, hint);

        // A hint beyond the ladder cap is honored uncapped (documented:
        // the 10-minute ceiling bounds the ladder, not the server).
        let huge = Duration::from_secs(3_600);
        let mut circuit = PlatformCircuit::default();
        let directive = circuit.record_failure(now, Some(huge), BREAKER_COOLDOWN);
        assert_eq!(directive.wait, huge);
    }

    /// The threshold counts *consecutive* backoffs: interleaved
    /// successes keep a healthy platform closed even after many
    /// isolated failures (熔断不误伤偶发失败).
    #[tokio::test(start_paused = true)]
    async fn breaker_threshold_counts_consecutive_backoffs_only() {
        let now = tokio::time::Instant::now();
        let mut circuit = PlatformCircuit::default();
        for _ in 0..10 {
            // Two backoffs, then a success resets the ladder.
            circuit.record_failure(now, None, BREAKER_COOLDOWN);
            circuit.record_failure(now, None, BREAKER_COOLDOWN);
            assert_eq!(circuit.state, CircuitState::Closed);
            circuit.record_success();
        }
        assert_eq!(circuit, PlatformCircuit::default());
    }

    /// The map isolates platforms (其他平台不受影响): tripping one
    /// platform's entry never consults or disturbs another's.
    #[tokio::test(start_paused = true)]
    async fn breaker_platforms_are_isolated() {
        let breakers = PlatformBreakers::default();
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
        }
        assert_eq!(breakers.check("douyin"), Access::Refused);
        // Every other platform is untouched — allowed, and recording
        // there never wakes the tripped entry.
        assert_eq!(breakers.check("tiktok"), Access::Allowed);
        breakers.record_failure("tiktok", None);
        assert_eq!(breakers.check("douyin"), Access::Refused);
        assert_eq!(breakers.check("tiktok"), Access::Allowed);
    }

    /// The map's recovery clock runs on tokio time: after the cooldown
    /// elapses (simulated clock), the refused platform probes again,
    /// and a successful probe closes the circuit (下周期自动恢复).
    #[tokio::test(start_paused = true)]
    async fn breaker_recovers_after_the_cooldown() {
        let breakers = PlatformBreakers::default();
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
        }
        assert_eq!(breakers.check("douyin"), Access::Refused);

        // The cooldown elapses on the simulated clock.
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
        assert_eq!(breakers.check("douyin"), Access::Allowed);
        breakers.record_success("douyin");
        assert_eq!(breakers.check("douyin"), Access::Allowed);
    }

    /// 挂账 2 (调度器语境下单飞): while a platform's recovery probe is
    /// in flight, every other concurrent check on the map is refused —
    /// the probe's outcome releases the slot and the next check is
    /// allowed again. The failed-probe twin: the re-opened circuit's
    /// next window is single-flight too.
    #[tokio::test(start_paused = true)]
    async fn breaker_half_open_probe_is_single_flight() {
        let breakers = PlatformBreakers::default();
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
        }
        // The cooldown elapses on the simulated clock.
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;

        // The first check past the deadline claims the probe; every
        // concurrent one fails fast with the open circuit's refusal.
        assert_eq!(breakers.check("douyin"), Access::Allowed);
        for _ in 0..5 {
            assert_eq!(
                breakers.check("douyin"),
                Access::Refused,
                "concurrent probes converge to the single in-flight one"
            );
        }
        // The probe's outcome releases the slot.
        breakers.record_success("douyin");
        assert_eq!(breakers.check("douyin"), Access::Allowed);

        // The failed probe re-opens with a fresh cooldown; that window
        // is single-flight as well.
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
        }
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
        assert_eq!(breakers.check("douyin"), Access::Allowed);
        assert_eq!(breakers.check("douyin"), Access::Refused);
        breakers.record_failure("douyin", None);
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
        assert_eq!(breakers.check("douyin"), Access::Allowed);
        assert_eq!(breakers.check("douyin"), Access::Refused);
    }

    /// 挂账 1 (下一个调度周期自动恢复): the scheduler's published binding
    /// restyles the cooldown — a bound platform is still open past the
    /// default window and probes only at its bound period; an unbound
    /// platform keeps the default. Publishing wholesale means a later,
    /// smaller map reverts platforms to the default.
    #[tokio::test(start_paused = true)]
    async fn breaker_cooldown_binds_to_the_scheduler_period() {
        let breakers = PlatformBreakers::default();
        let bound = Duration::from_secs(7200);
        let mut bindings = std::collections::HashMap::new();
        bindings.insert("douyin".to_owned(), bound);
        breakers.set_cooldown_overrides(bindings);

        // Trip the bound platform and an unbound one.
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
            breakers.record_failure("tiktok", None);
        }
        assert_eq!(breakers.cooldown_override("douyin"), Some(bound));
        assert_eq!(breakers.cooldown_override("tiktok"), None);

        // The default window elapses: tiktok probes, douyin does not
        // (the scheduler-bound rest is one scheduling period).
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
        assert_eq!(breakers.check("tiktok"), Access::Allowed);
        assert_eq!(breakers.check("douyin"), Access::Refused);

        // The bound period elapses: douyin probes (and the probe
        // succeeds → closed).
        tokio::time::advance(bound - BREAKER_COOLDOWN).await;
        assert_eq!(breakers.check("douyin"), Access::Allowed);
        breakers.record_success("douyin");
        assert_eq!(breakers.check("douyin"), Access::Allowed);

        // Wholesale replacement: an empty binding reverts douyin to the
        // default window (the disabled-task self-heal).
        breakers.set_cooldown_overrides(std::collections::HashMap::new());
        assert_eq!(breakers.cooldown_override("douyin"), None);
        for _ in 0..BREAKER_THRESHOLD {
            breakers.record_failure("douyin", None);
        }
        tokio::time::advance(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
        assert_eq!(
            breakers.check("douyin"),
            Access::Allowed,
            "the reverted platform probes at the default window again"
        );
    }

    /// 挂账 3 (GatePermit::drop 与 resize 的 TOCTOU): under concurrent
    /// acquire/drop churn with a resizer toggling the limit, the gate
    /// never admits more holders than the running limit allows — the
    /// permit return happens inside the state lock, so a resize's
    /// `forget_permits` accounting can never straddle the drop's
    /// decision and its actual return (the over-admission the review
    /// found). The end state pins the accounting exactly: every permit
    /// settled, the semaphore holds the final limit.
    ///
    /// A multi-thread runtime is required: the race window is inside
    /// `Drop`'s synchronous tail, unreachable by other tasks on a
    /// single-threaded runtime.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn gate_never_over_admits_under_concurrent_drop_and_resize() {
        use std::sync::atomic::AtomicUsize;

        let gate = Arc::new(ConcurrencyGate::new(2));
        let holders = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));

        let workers = {
            let gate = Arc::clone(&gate);
            let holders = Arc::clone(&holders);
            let max_seen = Arc::clone(&max_seen);
            (0..6u32).map(move |_| {
                let gate = Arc::clone(&gate);
                let holders = Arc::clone(&holders);
                let max_seen = Arc::clone(&max_seen);
                tokio::spawn(async move {
                    for _ in 0..400 {
                        let permit = gate.acquire().await;
                        let now = holders.fetch_add(1, Ordering::SeqCst) + 1;
                        max_seen.fetch_max(now, Ordering::SeqCst);
                        // A yield widens the interleavings the resizer
                        // can land in — the churn the race lived in.
                        tokio::task::yield_now().await;
                        holders.fetch_sub(1, Ordering::SeqCst);
                        drop(permit);
                    }
                })
            })
        };

        // The resizer: toggle 1 ↔ 2 for the duration of the churn, then
        // settle at 2 so the end-state assertion reads a known limit.
        {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                for limit in (0..200).flat_map(|_| [1, 2]) {
                    gate.resize(limit);
                    tokio::task::yield_now().await;
                }
                gate.resize(2);
            })
            .await
            .expect("the resizer joins");
        }
        for worker in workers {
            worker.await.expect("the worker joins");
        }

        assert!(
            max_seen.load(Ordering::SeqCst) <= 2,
            "the gate over-admitted: {} concurrent holders on a limit-2 gate",
            max_seen.load(Ordering::SeqCst)
        );
        // Quiescent accounting: all permits returned, nothing lost or
        // leaked — the semaphore holds exactly the final limit.
        assert_eq!(gate.limit(), 2);
        assert_eq!(gate.semaphore.available_permits(), 2);
        assert_eq!(holders.load(Ordering::SeqCst), 0);
    }

    /// Fixtures for the table test: a closed circuit with `count`
    /// consecutive backoffs already recorded, and its open/half-open
    /// successors at the base instant.
    fn failed_circuit(count: u32, now: Instant) -> PlatformCircuit {
        let mut circuit = PlatformCircuit::default();
        for _ in 0..count {
            circuit.record_failure(now, None, BREAKER_COOLDOWN);
        }
        circuit
    }

    fn open_circuit(now: Instant) -> PlatformCircuit {
        failed_circuit(BREAKER_THRESHOLD, now)
    }

    fn half_open_circuit(now: Instant) -> PlatformCircuit {
        let mut circuit = open_circuit(now);
        circuit.check(now + BREAKER_COOLDOWN);
        circuit
    }
}
