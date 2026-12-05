//! The session maintenance lane (T 3.3 / FR-AC-05, ACC-01/02): the
//! detection that keeps a stored Session honest and the domain event
//! that tells the Shell when one fell.
//!
//! # The two lanes that share one primitive
//!
//! ACC-01 names two detection moments — 任务使用前 + 每日定时巡检 — and
//! both are the *same* question ("do these cookies still authenticate?")
//! asked at different times, so both run through one primitive:
//! [`AccountService::inspect_session`], which drives the T 3.2 probe
//! seam ([`SessionProbe`], the paste flow's validator — one seam, both
//! callers) and lands the T 3.2 transition primitives:
//!
//! * **before-use** (T 3.4's caller): the acquisition run path will
//!   call [`AccountService::inspect_session`] before it hands a session
//!   to the adapter's `provide_session` contract. Today no run path
//!   carries an account binding yet (`listing`'s fetch passes
//!   `session: None`), so this lane ships the primitive plus its
//!   documentation — the wiring lands with T 3.4's binding column. An
//!   **Unverifiable** answer there means *proceed*: an unreachable
//!   platform must not block a task whose own request would answer
//!   `LoginExpired` anyway (that terminal then blocks the run run-level
//!   with `login_expired`, ACC-02's retryless rule).
//! * **daily inspection** ([`SessionInspector`]): a background loop
//!   that walks every `active` account through the primitive once per
//!   period (默认每日). The loop itself owns no policy — it is pure
//!   cadence over the primitive, so the whole ACC-01 matrix is
//!   primitive-level tests plus clock-injected cadence tests.
//!
//! # The verdict's three states (the probe's, verbatim)
//!
//! | Probe answer | Row effect | Event | Outcome |
//! |---|---|---|---|
//! | `Valid` | keep `active`, stamp `last_validated_at` (A1) | none | [`InspectionOutcome::StillActive`] |
//! | `LoginRequired` | `active → expired` through [`SessionEvent::SessionInvalidated`] (A3) | `session_expired` | [`InspectionOutcome::Invalidated`] |
//! | `Unverifiable` (network / undecodable) | **untouched** — an unreachable platform must not delete a login | none | [`InspectionOutcome::Unverifiable`] |
//!
//! The `session_expired` domain event (library-and-account model §3)
//! carries exactly `account_id` + `platform` — never session material
//! (INV-ACC-01; the payload is the whole contract). It rides a
//! broadcast channel ([`AccountService::subscribe_session_events`])
//! whose app-side forwarder relays it onto the Tauri event of the same
//! name (`app::spawn_session_expired_forwarder`), mirroring the
//! engine's `run_progress` / `library_entry_created` bridges. A
//! consumer falling behind skips the missed payloads and re-queries
//! the account rows — the event is a nudge, not a transport.
//!
//! N1 (FR-AC-05-N1, NFR-REL-03): the detection delay is bounded by one
//! inspection period — the failure is observed at the next pass, and
//! the transition + event land **synchronously inside that pass** (no
//! batching, no deferral; the pass does not return before the event is
//! on the channel). The daily default bounds the passive lane at 24h
//! while the before-use lane answers at task time; the N1 acceptance
//! is asserted with an injected 5-minute period (see the suite).
//!
//! INV-ACC-01 discipline: the unsealed cookie set exists in memory for
//! exactly the probe call and never reaches a log line — the probe's
//! own log discipline (`probe`'s module docs) carries the verdict only,
//! and this module's log lines carry ids and outcomes only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;

use crate::account::cookies::KeyCookies;
use crate::account::probe::{ProbeError, ProbeOutcome};
use crate::account::session::SessionEvent;
use crate::account::{AccountService, SessionFlowError, SessionStatus};

/// The `session_expired` domain event's payload (§3 领域事件表):
/// account_id + platform, nothing else — the two facts the Shell's two
/// reminder surfaces (账号页 badge + 任务行 marker) key on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SessionExpiredEvent {
    /// The account whose session fell.
    pub account_id: String,
    /// The platform the session belongs to.
    pub platform: String,
}

/// The broadcast capacity for session events. Small on purpose: the
/// events are rare (one per invalidation) and each consumer's reaction
/// is a re-query, so a lagged consumer losing an event self-heals on
/// the next one — the channel is a nudge, not a durable log.
pub(crate) const SESSION_EVENT_CAPACITY: usize = 16;

impl AccountService {
    /// Subscribes to the `session_expired` domain events (the
    /// app-side forwarder's receiver; tests subscribe to assert the
    /// Shell's view).
    pub fn subscribe_session_events(&self) -> broadcast::Receiver<SessionExpiredEvent> {
        self.session_events.subscribe()
    }

    /// One detection pass over one account — ACC-01's primitive, the
    /// shared seam of the before-use check and the daily inspection
    /// (see the module docs for the verdict table).
    ///
    /// Only an `active` row is probed: an already-`expired` account
    /// reports [`InspectionOutcome::Inactive`] (its recovery is the
    /// re-login entry's lane, FR-AC-06-A2 — a probe cannot recover
    /// it), and an unknown id reports [`InspectionOutcome::Missing`].
    ///
    /// Blocking SQLite work (the read, the stamp, the transition)
    /// runs on the blocking pool per the storage convention; the
    /// probe runs on the caller's async context.
    pub async fn inspect_session(
        &self,
        account_id: &str,
    ) -> Result<InspectionOutcome, MaintenanceError> {
        // 1. Read the row and unseal its cookie set (one blocking task:
        //    the unseal is in-memory, but it must not run on the async
        //    worker alongside the store read it feeds).
        let service = self.clone_parts();
        let account_id = account_id.to_owned();
        let loaded =
            tokio::task::spawn_blocking(move || -> Result<LoadedSession, MaintenanceError> {
                let Some(record) = service.store.get(&account_id)? else {
                    return Ok(LoadedSession::Refused(InspectionOutcome::Missing));
                };
                if record.status != SessionStatus::Active {
                    return Ok(LoadedSession::Refused(InspectionOutcome::Inactive));
                }
                let Some(sealed) = service.store.sealed_cookies(&account_id)? else {
                    return Ok(LoadedSession::Refused(InspectionOutcome::Missing));
                };
                let header = service
                    .cipher
                    .open(&account_id, &record.platform, &sealed)
                    .map_err(|error| MaintenanceError::Task(error.to_string()))?;
                Ok(LoadedSession::Cookies(
                    record,
                    KeyCookies::from_cookie_header(&header),
                ))
            })
            .await
            .map_err(|error| MaintenanceError::Task(error.to_string()))??;
        let (record, cookies) = match loaded {
            LoadedSession::Cookies(record, cookies) => (record, cookies),
            LoadedSession::Refused(outcome) => return Ok(outcome),
        };

        // 2. The probe — the paste flow's own seam, the same verdict.
        //    The probe's START stamp rides along for the LoginRequired
        //    branch's stale-verdict guard (T 3.3 挂账, see below).
        let probe_started_at =
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let outcome = match self.probe.probe(&cookies).await {
            Ok(ProbeOutcome::Valid) => {
                // A1: keep active, refresh the audit stamp. The stamp's
                // active-guard is best-effort under a concurrent
                // invalidation (the row's own writer stands; the stamp
                // refusing just means the row moved on).
                let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                let service = self.clone_parts();
                let account_id = record.account_id.clone();
                let stamped = tokio::task::spawn_blocking(move || {
                    service.store.touch_validated(&account_id, &stamp)
                })
                .await
                .map_err(|error| MaintenanceError::Task(error.to_string()))??;
                if !stamped {
                    tracing::debug!(
                        account_id = %record.account_id,
                        "the validation stamp found no active row (the state moved on)"
                    );
                }
                InspectionOutcome::StillActive
            }
            Ok(ProbeOutcome::LoginRequired) => {
                // A3: 验证失败/平台踢下线 — the transition primitive,
                // then the event. The event lands before this pass
                // returns (N1: no deferral).
                //
                // **The stale-verdict guard (T 3.3 挂账, landed with T 3.4)**:
                // the reviewer's "判决时比对探测起始时间戳" reading. The
                // probe carried the cookie copy it read at the start; if
                // the row was validated (or recovered — both stamp
                // `last_validated_at`) **after** the probe began, a
                // fresher login stands on the row than the one this
                // verdict judged, and the invalidation must not stomp
                // it. The residual window is the stamp's one-second
                // granularity (a recovery inside the same second as
                // the probe start compares equal and lets the verdict
                // through) — accepted and recorded: the alternative
                // (an epoch counter column) buys one second of
                // narrowing on a human-scale race.
                let service = self.clone_parts();
                let account_id = record.account_id.clone();
                let stale = tokio::task::spawn_blocking(move || {
                    service
                        .store
                        .get(&account_id)
                        .map(|row| {
                            row.and_then(|row| row.last_validated_at)
                                .is_some_and(|validated| validated > probe_started_at)
                        })
                        .map_err(MaintenanceError::from)
                })
                .await
                .map_err(|error| MaintenanceError::Task(error.to_string()))??;
                if stale {
                    tracing::info!(
                        account_id = %record.account_id,
                        "the invalidation verdict is stale (the row was validated after the probe began); the row stands"
                    );
                    return Ok(InspectionOutcome::Inactive);
                }
                let service = self.clone_parts();
                let account_id = record.account_id.clone();
                let transitioned = tokio::task::spawn_blocking(move || {
                    service.apply_session_event(&account_id, SessionEvent::SessionInvalidated)
                })
                .await
                .map_err(|error| MaintenanceError::Task(error.to_string()))?;
                match transitioned {
                    Ok(_) => {
                        // Ids only — the payload is account_id +
                        // platform, never session material.
                        let event = SessionExpiredEvent {
                            account_id: record.account_id.clone(),
                            platform: record.platform.clone(),
                        };
                        // A closed channel (no subscriber ever spawned)
                        // is not an error: the transition stands.
                        let _ = self.session_events.send(event);
                        tracing::info!(
                            account_id = %record.account_id,
                            platform = %record.platform,
                            "session expired: the inspection invalidated the login (ACC-02)"
                        );
                        InspectionOutcome::Invalidated
                    }
                    Err(SessionFlowError::Illegal(_) | SessionFlowError::Guarded { .. }) => {
                        // The row moved concurrently (another lane's
                        // invalidation, or a re-login recovery racing
                        // this verdict): the row's own writer stands.
                        tracing::debug!(
                            account_id = %record.account_id,
                            "the invalidation found the row already moved"
                        );
                        InspectionOutcome::Inactive
                    }
                    Err(other) => return Err(MaintenanceError::from(other)),
                }
            }
            Err(error @ ProbeError::Network(_)) | Err(error @ ProbeError::Unverifiable { .. }) => {
                // 不可验证 → 保守不动 (T 3.2's probe semantics carried
                // into the lane): an unreachable platform never deletes
                // a login.
                tracing::warn!(
                    account_id = %record.account_id,
                    platform = %record.platform,
                    %error,
                    "the session inspection could not verify; the row stays untouched"
                );
                InspectionOutcome::Unverifiable
            }
        };
        Ok(outcome)
    }
}

/// One inspection's verdict — the probe's three answers plus the two
/// row-state refusals (see the module docs' table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectionOutcome {
    /// 巡检有效: the row stays `active` and `last_validated_at` moved
    /// (FR-AC-05-A1).
    StillActive,
    /// 踢下线: the row moved `active → expired` and the
    /// `session_expired` event is on the channel (FR-AC-05-A3).
    Invalidated,
    /// 不可验证: the row is untouched (保守不动).
    Unverifiable,
    /// The row is not `active` (already expired) — nothing to inspect.
    Inactive,
    /// No account row carries the id.
    Missing,
}

/// The blocking read's answer: the unsealed probe input, or the
/// row-state refusal that ends the inspection before any probe runs.
enum LoadedSession {
    /// The row is active; its record and unsealed cookie set.
    Cookies(crate::account::store::AccountRecord, KeyCookies),
    /// The row refused the inspection (missing or not active).
    Refused(InspectionOutcome),
}

/// The maintenance lane's failure surface — the outcomes above are
/// *answers*; only infrastructure failures land here.
#[derive(Debug, thiserror::Error)]
pub enum MaintenanceError {
    /// The blocking store task did not complete.
    #[error("the maintenance task did not complete: {0}")]
    Task(String),
    /// The store read or write failed.
    #[error(transparent)]
    Store(#[from] crate::account::AccountStoreError),
}

impl From<SessionFlowError> for MaintenanceError {
    fn from(error: SessionFlowError) -> Self {
        match error {
            SessionFlowError::Store(store) => MaintenanceError::Store(store),
            other => MaintenanceError::Task(other.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// The daily inspection loop (ACC-01's 巡检 half)
// ---------------------------------------------------------------------------

/// The inspection loop's cadence knobs. Defaults are the live app's:
/// the first pass runs as soon as the loop starts (a freshly started
/// app validates its logins immediately — the "每日" cadence then takes
/// over), and every pass is one probe round over the `active` rows.
///
/// Tests inject a short period (the N1 suite uses 5 minutes) and drive
/// the loop under `tokio::time::pause()` — no real sleep ever runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InspectorConfig {
    /// The delay before the first pass (the loop's own startup grace;
    /// zero in tests).
    pub first_pass_delay: Duration,
    /// The inspection cadence — 默认每日.
    pub period: Duration,
}

impl Default for InspectorConfig {
    fn default() -> Self {
        Self {
            first_pass_delay: Duration::from_secs(0),
            period: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// The running inspector's controls: a stop for shutdown. The loop
/// parks on its next wake otherwise; an in-flight pass finishes (the
/// inspector never aborts a transition mid-write). The task itself
/// detaches — the loop's lifetime is the app's, and a stop is observed
/// at the next wake.
#[derive(Clone)]
pub struct InspectorHandle {
    stop: Arc<AtomicBool>,
}

impl InspectorHandle {
    /// Stops the loop at its next wake (idempotent).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Starts the daily inspection loop (ACC-01 巡检): one pass over every
/// `active` account per period, forever. Spawns on the ambient runtime
/// — the app wiring enters tauri's runtime for the spawn (the
/// scheduler's own `block_on` wrap pattern); the paused test clock
/// drives the same loop through `tokio::time::advance`.
pub fn start_inspector(service: Arc<AccountService>, config: InspectorConfig) -> InspectorHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_loop = Arc::clone(&stop);
    tokio::spawn(async move {
        if config.first_pass_delay > Duration::from_secs(0) {
            tokio::time::sleep(config.first_pass_delay).await;
        }
        loop {
            if stop_for_loop.load(Ordering::Relaxed) {
                break;
            }
            run_inspection_pass(Arc::clone(&service)).await;
            tokio::time::sleep(config.period).await;
        }
    });
    InspectorHandle { stop }
}

/// One pass: every `active` account through the primitive, in list
/// order, sequentially — the probe is a lightweight GET, and a
/// serialized pass keeps the platform load minimal (风控优先于完成率).
/// A row deleted mid-pass reports `Missing` from the primitive and is
/// simply skipped; an infrastructure failure aborts the *pass* (not
/// the loop) with a warning — the next period retries.
async fn run_inspection_pass(service: Arc<AccountService>) {
    let rows = {
        let store = Arc::clone(&service.store);
        match tokio::task::spawn_blocking(move || store.list()).await {
            Ok(Ok(rows)) => rows,
            Ok(Err(error)) => {
                tracing::warn!(%error, "the inspection pass could not list accounts");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "the inspection pass's listing task failed");
                return;
            }
        }
    };
    let mut still_active = 0usize;
    let mut invalidated = 0usize;
    let mut unverifiable = 0usize;
    for row in rows {
        if row.status != SessionStatus::Active {
            continue;
        }
        match service.inspect_session(&row.account_id).await {
            Ok(InspectionOutcome::StillActive) => still_active += 1,
            Ok(InspectionOutcome::Invalidated) => invalidated += 1,
            Ok(InspectionOutcome::Unverifiable) => unverifiable += 1,
            // The row vanished or moved on mid-pass — the next pass
            // re-reads the truth.
            Ok(InspectionOutcome::Inactive | InspectionOutcome::Missing) => {}
            Err(error) => {
                tracing::warn!(
                    account_id = %row.account_id,
                    %error,
                    "one account's inspection failed; the pass continues"
                );
            }
        }
    }
    if invalidated > 0 || unverifiable > 0 {
        tracing::info!(
            still_active,
            invalidated,
            unverifiable,
            "session inspection pass complete"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::cookies::KeyCookies;
    use crate::account::crypto::{AccountCipher, StaticKeyProvider};
    use crate::account::login::complete_login;
    use crate::account::probe::{ProbeError, ProbeOutcome, SessionProbe};
    use crate::account::store::AccountStore;
    use crate::account::{AccountService, NoAccountBindings, SessionStatus};
    use async_trait::async_trait;
    use std::sync::atomic::AtomicUsize;

    /// A probe whose verdict flips on a script: `LoginRequired` after
    /// the Nth call (the "platform kicks the account off" moment).
    struct FlipProbe {
        valid_for: AtomicUsize,
    }

    #[async_trait]
    impl SessionProbe for FlipProbe {
        async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
            let seen = self.valid_for.fetch_sub(1, Ordering::SeqCst);
            if seen > 0 {
                Ok(ProbeOutcome::Valid)
            } else {
                Ok(ProbeOutcome::LoginRequired)
            }
        }
    }

    /// A probe that can never reach the platform.
    struct UnreachableProbe;

    #[async_trait]
    impl SessionProbe for UnreachableProbe {
        async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
            Err(ProbeError::Network("the mock transport is down".to_owned()))
        }
    }

    /// The harness: an in-memory service over the static key, one
    /// landed account, and the scripted probe.
    struct Harness {
        service: Arc<AccountService>,
        store: Arc<AccountStore>,
        account_id: String,
    }

    impl Harness {
        fn with_probe(probe: Arc<dyn SessionProbe>) -> Self {
            let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
            let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
            let service = Arc::new(AccountService::with_parts(
                Arc::clone(&store),
                Arc::clone(&cipher),
                Arc::new(NoAccountBindings),
                probe,
            ));
            let cookies = KeyCookies::from_pairs([
                ("sessionid".to_owned(), "maintenance-a".to_owned()),
                ("ttwid".to_owned(), "maintenance-ttwid".to_owned()),
            ]);
            let account_id =
                complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
            Self {
                service,
                store,
                account_id,
            }
        }
    }

    /// FR-AC-05-A1: a passing probe keeps the row `active` and moves
    /// `last_validated_at` (stamped against a past insert stamp so the
    /// refresh is unambiguous).
    #[tokio::test]
    async fn a_valid_probe_keeps_active_and_stamps() {
        let harness = Harness::with_probe(Arc::new(FlipProbe {
            valid_for: AtomicUsize::new(10),
        }));
        // Age the row's stamp into the past so the refresh is visible.
        harness
            .store
            .raw_exec("UPDATE account SET last_validated_at = '2020-01-01T00:00:00Z'")
            .expect("age the stamp");
        let account_id = harness.account_id.clone();
        let outcome = harness
            .service
            .inspect_session(&account_id)
            .await
            .expect("the inspection runs");
        assert_eq!(outcome, InspectionOutcome::StillActive);
        let record = harness.store.get(&account_id).expect("get").expect("row");
        assert_eq!(record.status, SessionStatus::Active);
        assert_ne!(
            record.last_validated_at.as_deref(),
            Some("2020-01-01T00:00:00Z")
        );
    }

    /// FR-AC-05-A3: a kicked-off login flips `active → expired` through
    /// the transition primitive and puts the `session_expired` event on
    /// the channel — with exactly the §3 payload (account_id +
    /// platform).
    #[tokio::test]
    async fn a_login_required_probe_expires_and_emits() {
        let harness = Harness::with_probe(Arc::new(FlipProbe {
            valid_for: AtomicUsize::new(0),
        }));
        let mut events = harness.service.subscribe_session_events();
        let account_id = harness.account_id.clone();
        let outcome = harness
            .service
            .inspect_session(&account_id)
            .await
            .expect("the inspection runs");
        assert_eq!(outcome, InspectionOutcome::Invalidated);
        let record = harness.store.get(&account_id).expect("get").expect("row");
        assert_eq!(record.status, SessionStatus::Expired);
        // The event is already on the channel (N1: no deferral — the
        // pass returned only after the send).
        let event = events
            .try_recv()
            .expect("the session_expired event is on the channel");
        assert_eq!(
            event,
            SessionExpiredEvent {
                account_id: account_id.clone(),
                platform: "douyin".to_owned(),
            }
        );
    }

    /// The unverifiable verdict: 保守不动 — the row stays exactly as it
    /// was (active, same stamp), no event.
    #[tokio::test]
    async fn an_unverifiable_probe_leaves_the_row_untouched() {
        let harness = Harness::with_probe(Arc::new(UnreachableProbe));
        let mut events = harness.service.subscribe_session_events();
        let account_id = harness.account_id.clone();
        let outcome = harness
            .service
            .inspect_session(&account_id)
            .await
            .expect("the inspection runs");
        assert_eq!(outcome, InspectionOutcome::Unverifiable);
        let record = harness.store.get(&account_id).expect("get").expect("row");
        assert_eq!(record.status, SessionStatus::Active);
        assert!(
            events.try_recv().is_err(),
            "no event for an unverifiable answer"
        );
    }

    /// Non-active and unknown rows are refused before any probe runs.
    #[tokio::test]
    async fn inactive_and_unknown_rows_refuse_before_probing() {
        let harness = Harness::with_probe(Arc::new(FlipProbe {
            valid_for: AtomicUsize::new(10),
        }));
        let account_id = harness.account_id.clone();
        harness
            .service
            .apply_session_event(&account_id, SessionEvent::SessionInvalidated)
            .expect("expire first");
        assert_eq!(
            harness
                .service
                .inspect_session(&account_id)
                .await
                .expect("the inspection runs"),
            InspectionOutcome::Inactive
        );
        assert_eq!(
            harness
                .service
                .inspect_session("no-such-account")
                .await
                .expect("the inspection runs"),
            InspectionOutcome::Missing
        );
    }

    // -----------------------------------------------------------------
    // The daily loop (clock-injected: the cadence and its trigger
    // moments — no real sleep ever runs)
    // -----------------------------------------------------------------

    /// A probe with a scripted verdict sequence and a call counter —
    /// the loop tests read the cadence off the counter and the moment
    /// off the paused clock. Once the script drains, the fallback
    /// verdict answers (the "platform behavior from then on").
    struct ScriptedProbe {
        verdicts: std::sync::Mutex<std::collections::VecDeque<ProbeOutcome>>,
        fallback: ProbeOutcome,
        calls: AtomicUsize,
    }

    impl ScriptedProbe {
        fn new(verdicts: Vec<ProbeOutcome>, fallback: ProbeOutcome) -> Arc<Self> {
            Arc::new(Self {
                verdicts: std::sync::Mutex::new(verdicts.into()),
                fallback,
                calls: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl SessionProbe for ScriptedProbe {
        async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut script = self.verdicts.lock().expect("the probe script");
            match script.pop_front() {
                Some(verdict) => Ok(verdict),
                None => Ok(self.fallback),
            }
        }
    }

    /// Waits (bounded, simulated) until the probe's call count is
    /// reached — the auto-advancing paused clock drives the loop's
    /// timers while this polls.
    async fn await_probe_calls(probe: &ScriptedProbe, want: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            if probe.calls() >= want {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the probe never reached {want} calls (currently {})",
                probe.calls()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The cadence: one pass per injected period, on the tick — the
    /// negative bracket (period − 1s: no second pass) and the positive
    /// one (past the tick: the second pass) pin the trigger instant,
    /// not just the count.
    #[tokio::test(start_paused = true)]
    async fn the_inspector_passes_once_per_period_on_the_tick() {
        let probe = ScriptedProbe::new(vec![ProbeOutcome::Valid; 50], ProbeOutcome::Valid);
        let harness = Harness::with_probe(Arc::clone(&probe) as Arc<dyn SessionProbe>);
        let inspector = start_inspector(
            Arc::clone(&harness.service),
            InspectorConfig {
                first_pass_delay: Duration::from_secs(0),
                period: Duration::from_secs(300),
            },
        );

        // The first pass runs as the loop starts (first_pass_delay 0).
        await_probe_calls(&probe, 1).await;
        // The negative bracket: a period minus one second holds at one.
        tokio::time::sleep(Duration::from_secs(299)).await;
        assert_eq!(probe.calls(), 1, "no pass before the tick");
        // Past the tick: the second pass fires.
        tokio::time::sleep(Duration::from_secs(2)).await;
        await_probe_calls(&probe, 2).await;
        inspector.stop();
    }

    /// FR-AC-05-N1 (injected clock): the detection delay is bounded by
    /// one inspection period — a login that falls just after a passing
    /// pass is detected **at the very next tick**, with the transition
    /// and the event landing inside that pass (no deferral). The
    /// 5-minute period here is the injected bound the acceptance's
    /// "<5min" reads against (the production default is the daily
    /// cadence; the before-use lane answers at task time).
    #[tokio::test(start_paused = true)]
    async fn a_failure_between_passes_is_detected_at_the_next_tick_within_the_period() {
        // Pass 1 sees a valid session; the platform kicks the account
        // off immediately after (every later verdict is LoginRequired).
        let probe = ScriptedProbe::new(vec![ProbeOutcome::Valid], ProbeOutcome::LoginRequired);
        let harness = Harness::with_probe(Arc::clone(&probe) as Arc<dyn SessionProbe>);
        let mut events = harness.service.subscribe_session_events();
        let account_id = harness.account_id.clone();
        let inspector = start_inspector(
            Arc::clone(&harness.service),
            InspectorConfig {
                first_pass_delay: Duration::from_secs(0),
                period: Duration::from_secs(300),
            },
        );

        // The failing moment: right after the first (passing) pass.
        await_probe_calls(&probe, 1).await;
        let failed_at = tokio::time::Instant::now();

        // The next tick detects it: the row expires and the event is
        // on the channel, both inside the pass.
        let deadline = failed_at + Duration::from_secs(300);
        let detected_at = loop {
            let record = harness.store.get(&account_id).expect("get");
            if record
                .as_ref()
                .is_some_and(|row| row.status == SessionStatus::Expired)
            {
                break tokio::time::Instant::now();
            }
            assert!(
                tokio::time::Instant::now() < deadline + Duration::from_secs(60),
                "the failure was never detected"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let delay = detected_at.duration_since(failed_at);
        assert!(
            delay <= Duration::from_secs(300),
            "the detection delay is bounded by one period (N1, got {delay:?})"
        );
        assert!(
            delay >= Duration::from_secs(299),
            "the detection lands on the tick, not early (got {delay:?})"
        );
        // The event arrived with the §3 payload (account_id + platform).
        let event = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("the event arrives promptly")
            .expect("the channel is live");
        assert_eq!(
            event,
            SessionExpiredEvent {
                account_id: account_id.clone(),
                platform: "douyin".to_owned(),
            }
        );
        // The next pass leaves the expired row alone — it is skipped
        // before any probe (no recovery by probing; that is the
        // re-login lane's job), so the call count stays put.
        tokio::time::sleep(Duration::from_secs(300)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            probe.calls(),
            2,
            "the expired row is skipped, not re-probed"
        );
        assert_eq!(
            harness.store.get(&account_id).unwrap().unwrap().status,
            SessionStatus::Expired
        );
        inspector.stop();
    }
}
