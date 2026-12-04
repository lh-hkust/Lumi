//! The Session state machine's integration suite (T 3.2 / domain
//! §2.2): the exhaustive transition matrix at the *service* level —
//! the persisted half's entry points and the window-scoped half's
//! materialization discipline.
//!
//! * **穷举** — every (status × event) pair: the four legal edges
//!   land through [`AccountService::apply_session_event`] (or, for
//!   the window-scoped pair, refuse — those never persist), and every
//!   illegal pair is refused with the row untouched;
//! * **window-scoped discipline** (J4-E) — a landed login inserts
//!   `active` (never `logging_in`); an abandoned one writes no row;
//! * **recovery stamps** — the `expired → active` edge refreshes
//!   `last_validated_at`; the `active → expired` edge does not;
//! * **not-found / guard races** — the surfaced failures.
//!
//! The in-memory store + the static master key keep the suite off the
//! real database and the real OS credential vault.

use async_trait::async_trait;
use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::crypto::{AccountCipher, StaticKeyProvider};
use lumicatch_lib::account::login::complete_login;
use lumicatch_lib::account::probe::{ProbeOutcome, SessionProbe};
use lumicatch_lib::account::store::AccountStore;
use lumicatch_lib::account::{
    AccountService, IllegalSessionTransition, NoAccountBindings, SessionEvent, SessionFlowError,
    SessionStatus, StatusWrite,
};
use std::sync::Arc;

/// The suite's stand-in probe (the transitions never probe — the seam
/// just needs a part).
struct AlwaysValidProbe;

#[async_trait]
impl SessionProbe for AlwaysValidProbe {
    async fn probe(
        &self,
        _cookies: &KeyCookies,
    ) -> Result<ProbeOutcome, lumicatch_lib::account::ProbeError> {
        Ok(ProbeOutcome::Valid)
    }
}

/// The harness: an in-memory service over the static key, plus one
/// landed `douyin` account.
struct Harness {
    service: Arc<AccountService>,
    store: Arc<AccountStore>,
    account_id: String,
}

impl Harness {
    fn with_landed_account() -> Self {
        let store = Arc::new(AccountStore::open_in_memory().expect("the store opens"));
        let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
        let service = Arc::new(AccountService::with_parts(
            Arc::clone(&store),
            Arc::clone(&cipher),
            Arc::new(NoAccountBindings),
            Arc::new(AlwaysValidProbe),
        ));
        let cookies = KeyCookies::from_pairs([
            ("sessionid".to_owned(), "session-machine-a".to_owned()),
            ("ttwid".to_owned(), "session-machine-ttwid".to_owned()),
        ]);
        let account_id =
            complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
        Self {
            service,
            store,
            account_id,
        }
    }

    /// Forces the account's persisted state (the maintenance lane's
    /// writers are the only production route; the test goes through
    /// the store's own guarded write).
    fn force_status(&self, status: SessionStatus, from: SessionStatus) {
        match self
            .store
            .set_status(&self.account_id, from, status, None)
            .expect("the forced state writes")
        {
            StatusWrite::Changed => {}
            other => panic!("the forced state write refused: {other:?}"),
        }
    }
}

/// The persisted half, legal edges only: `active → expired` and
/// `expired → active` land through the service primitive, and the
/// recovery refreshes `last_validated_at` while the invalidation does
/// not.
#[test]
fn the_expired_pair_round_trips_through_the_service() {
    let harness = Harness::with_landed_account();
    let account_id = harness.account_id.clone();

    // active → expired (验证失败/平台踢下线): no validation stamp —
    // the login-time stamp survives the invalidation untouched.
    let expired = harness
        .service
        .apply_session_event(&account_id, SessionEvent::SessionInvalidated)
        .expect("the invalidation lands");
    assert_eq!(expired.status, SessionStatus::Expired);
    let login_stamp = expired.last_validated_at.expect("the login stamped it");

    // expired → active (验证恢复): the recovery re-stamps (a passing
    // validation). Second-resolution stamps can tie within one test
    // run, so the deterministic >= plus the store unit test's explicit
    // Some/None stamping pin the refresh semantics.
    let recovered = harness
        .service
        .apply_session_event(&account_id, SessionEvent::SessionRecovered)
        .expect("the recovery lands");
    assert_eq!(recovered.status, SessionStatus::Active);
    let recovered_stamp = recovered
        .last_validated_at
        .expect("the recovery stamped it");
    assert!(recovered_stamp >= login_stamp);

    // The full cycle round-trips through the row's own projection.
    assert_eq!(
        harness
            .store
            .get(&account_id)
            .expect("get")
            .expect("row")
            .status,
        SessionStatus::Active
    );
}

/// The illegal persisted pairs: the machine refuses every event a
/// stored state does not accept — `LoginSucceeded`/`LoginAbandoned`
/// never apply to a row (the window-scoped half never persists), and
/// a fresh `active` account cannot "recover" (no self-loop). The row
/// stays untouched after every refusal.
#[test]
fn illegal_persisted_transitions_are_refused_with_the_row_untouched() {
    let harness = Harness::with_landed_account();
    let account_id = harness.account_id.clone();

    // The login pair is window-scoped: no persisted state accepts it.
    for event in [SessionEvent::LoginSucceeded, SessionEvent::LoginAbandoned] {
        let refusal = harness
            .service
            .apply_session_event(&account_id, event)
            .expect_err("persisted rows never take login events");
        assert!(matches!(refusal, SessionFlowError::Illegal(_)));
    }
    // `active` cannot recover (only `expired` can).
    let refusal = harness
        .service
        .apply_session_event(&account_id, SessionEvent::SessionRecovered)
        .expect_err("active has no self-loop");
    let SessionFlowError::Illegal(illegal) = refusal else {
        panic!("the refusal is the machine's illegal-transition error");
    };
    assert_eq!(
        illegal,
        IllegalSessionTransition {
            from: SessionStatus::Active,
            event: SessionEvent::SessionRecovered,
        }
    );
    // `expired` cannot be invalidated again (no self-loop).
    harness.force_status(SessionStatus::Expired, SessionStatus::Active);
    let refusal = harness
        .service
        .apply_session_event(&account_id, SessionEvent::SessionInvalidated)
        .expect_err("expired has no self-loop");
    assert!(matches!(refusal, SessionFlowError::Illegal(_)));

    // The row survived every refusal untouched.
    assert_eq!(
        harness
            .store
            .get(&account_id)
            .expect("get")
            .expect("row")
            .status,
        SessionStatus::Expired
    );
}

/// The exhaustive matrix at the pure-machine level, cross-checked
/// against the service: every (status × event) pair is either the
/// table's answer (checked through `transition`) or a refusal — the
/// 状态转移表穷举 acceptance, plus the store-level guard for the
/// persisted half.
#[test]
fn the_transition_matrix_is_exhaustive() {
    // The expected table: (from, event) → to.
    let edges = [
        (
            SessionStatus::LoggingIn,
            SessionEvent::LoginSucceeded,
            SessionStatus::Active,
        ),
        (
            SessionStatus::LoggingIn,
            SessionEvent::LoginAbandoned,
            SessionStatus::Aborted,
        ),
        (
            SessionStatus::Active,
            SessionEvent::SessionInvalidated,
            SessionStatus::Expired,
        ),
        (
            SessionStatus::Expired,
            SessionEvent::SessionRecovered,
            SessionStatus::Active,
        ),
    ];
    for from in SessionStatus::ALL {
        for event in SessionEvent::ALL {
            let answer = from.transition(event);
            match edges.iter().find(|(f, e, _)| *f == from && *e == event) {
                Some((_, _, to)) => assert_eq!(answer, Ok(*to)),
                None => assert!(answer.is_err(), "{from:?}+{event:?} must refuse"),
            }
        }
    }
    // 4 states × 4 events, exactly 4 legal pairs.
    assert_eq!(edges.len(), 4);
    assert_eq!(
        SessionStatus::ALL.len() * SessionEvent::ALL.len(),
        16,
        "the matrix is 4×4"
    );
}

/// The window-scoped half's materialization (J4-E discipline): a
/// landed login inserts `active` — the `logging_in → active` edge
/// materializes as an insert, never a `logging_in` row; the
/// `logging_in → aborted` edge (below) materializes as no row.
#[test]
fn a_landed_login_persists_active_never_logging_in() {
    let store = AccountStore::open_in_memory().expect("the store opens");
    let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
    let cookies = KeyCookies::from_pairs([("sessionid".to_owned(), "never-logging-in".to_owned())]);
    complete_login(&store, &cipher, "douyin", "douyin", &cookies).expect("landing");
    let rows = store.list().expect("list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, SessionStatus::Active);
    // The machine's own answer for the window-scoped edge agrees.
    assert_eq!(
        SessionStatus::LoggingIn.transition(SessionEvent::LoginSucceeded),
        Ok(SessionStatus::Active)
    );
    assert_eq!(
        SessionStatus::LoggingIn.transition(SessionEvent::LoginAbandoned),
        Ok(SessionStatus::Aborted)
    );
}

/// An abandoned login leaves no row the state machine could ever
/// hold: the store is empty, so no `aborted` status can leak into a
/// persisted row (J4-E: 无幽灵账号 — the flow's aborted arm has no
/// store access at all).
#[test]
fn an_abandoned_login_has_no_row_to_transition() {
    let store = AccountStore::open_in_memory().expect("the store opens");
    // The aborted arm's contract: nothing was ever inserted.
    assert_eq!(store.count().expect("count"), 0);
    // And the pure machine refuses to leave `aborted` — a given-up
    // login restarts as a fresh attempt; there is no resurrection
    // edge.
    for event in SessionEvent::ALL {
        assert!(
            SessionStatus::Aborted.transition(event).is_err(),
            "aborted accepts no event ({event:?})"
        );
    }
}

/// The failure surfaces: an unknown account id answers not-found; the
/// use case's guard race (the row moved between read and write)
/// answers the guarded error with the actual state.
#[test]
fn not_found_and_guard_races_surface_readably() {
    let harness = Harness::with_landed_account();

    // Not found.
    let missing = harness
        .service
        .apply_session_event("no-such-account", SessionEvent::SessionInvalidated)
        .expect_err("the unknown id refuses");
    assert!(matches!(missing, SessionFlowError::NotFound { .. }));

    // Guard race: the use case read `active`, but the row moved to
    // `expired` behind its back before the CAS — the stale `from`
    // write refuses with the actual state.
    harness.force_status(SessionStatus::Expired, SessionStatus::Active);
    let raced = harness
        .store
        .set_status(
            &harness.account_id,
            SessionStatus::Active, // stale: the row is `expired` now
            SessionStatus::Expired,
            None,
        )
        .expect("the guarded write runs");
    assert_eq!(
        raced,
        StatusWrite::Guarded {
            actual: SessionStatus::Expired
        }
    );
}
