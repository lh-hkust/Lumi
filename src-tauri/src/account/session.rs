//! The Session state vocabulary and transition machine (T 3.1 /
//! FR-AC-04, domain model §2.2; T 3.2 / FR-AC-01/02).
//!
//! The Account aggregate's `status` column stores exactly one of these
//! values — the login-state machine's full state set:
//!
//! ```text
//! [添加账号]        [登录成功/验证通过]
//!    ┌──────────┐        ┌─────────┐
//!    │ logging_in│──────▶│  active │◀────────┐
//!    └────┬─────┘        └────┬────┘         │[验证恢复]
//!         │[用户放弃/超时]    │[验证失败/平台踢下线]│
//!    ┌────▼─────┐      ┌────▼─────┐          │
//!    │  aborted │      │  expired │──────────┘
//!    └──────────┘      └──────────┘
//! ```
//!
//! **Scope split (T 3.1 ↔ T 3.2/T 3.3)**: T 3.1 owns the *storage* of
//! the state value — the column, the enum, the wire spelling. T 3.2
//! owns the *transition semantics*: the data-driven edge table below
//! ([`TRANSITIONS`]) and the exhaustive rejection of every other
//! (state, event) pair ([`SessionStatus::transition`]). T 3.3's
//! maintenance lane is the writer that drives the `expired` edges
//! through the exposed primitives ([`SessionEvent`] +
//! `AccountService::apply_session_event`).
//!
//! The `logging_in`/`aborted` half of the machine stays window-scoped
//! (M1's discipline, J4-E): those states live only while the login
//! window exists and never reach the database — a landed login inserts
//! `active` directly, an abandoned one writes no row at all.
//!
//! Unknown codes read off a row are refused (fail closed): a corrupt
//! or foreign `status` cell surfaces as a store error instead of
//! silently mapping onto a state.

use serde::Serialize;

/// One account's Session state as persisted in the `account` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// The login window is up and polling (window-scoped; never
    /// persisted — an aborted login writes no row, J4-E).
    LoggingIn,
    /// Login landed and the session is usable.
    Active,
    /// The session was invalidated by the platform (ACC-02); the
    /// maintenance lane (T 3.3) is the only writer.
    Expired,
    /// The user gave up mid-login (J4-E); window-scoped like
    /// [`SessionStatus::LoggingIn`] — never persisted.
    Aborted,
}

/// The domain event driving one Session state transition — one
/// variant per §2.2 edge label. The login lane (T 3.2) fires
/// [`SessionEvent::LoginSucceeded`] / [`SessionEvent::LoginAbandoned`];
/// the maintenance lane (T 3.3, ACC-01/02) fires the `expired` pair
/// through the exposed transition primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEvent {
    /// 登录成功 / 验证通过: `logging_in → active`.
    LoginSucceeded,
    /// 用户放弃 (J4-E — closing the login window, or the login-window
    /// deadline passing): `logging_in → aborted`.
    LoginAbandoned,
    /// 验证失败 / 平台踢下线 (ACC-02): `active → expired`.
    SessionInvalidated,
    /// 验证恢复 (a re-validation passing, FR-AC-06-A2's recover):
    /// `expired → active`.
    SessionRecovered,
}

impl SessionEvent {
    /// Every event, in the domain graph's edge order — the
    /// exhaustive-test helper.
    pub const ALL: [SessionEvent; 4] = [
        SessionEvent::LoginSucceeded,
        SessionEvent::LoginAbandoned,
        SessionEvent::SessionInvalidated,
        SessionEvent::SessionRecovered,
    ];
}

/// The state machine's edge table — the §2.2 graph, data-driven:
/// one row per legal edge, nothing else. [`SessionStatus::transition`]
/// reads it; the exhaustive test pins that it stays exactly the
/// domain's four edges (no self-loops, no duplicates, no extras).
const TRANSITIONS: [(SessionStatus, SessionEvent, SessionStatus); 4] = [
    // [登录成功/验证通过]
    (
        SessionStatus::LoggingIn,
        SessionEvent::LoginSucceeded,
        SessionStatus::Active,
    ),
    // [用户放弃/超时]
    (
        SessionStatus::LoggingIn,
        SessionEvent::LoginAbandoned,
        SessionStatus::Aborted,
    ),
    // [验证失败/平台踢下线]
    (
        SessionStatus::Active,
        SessionEvent::SessionInvalidated,
        SessionStatus::Expired,
    ),
    // [验证恢复]
    (
        SessionStatus::Expired,
        SessionEvent::SessionRecovered,
        SessionStatus::Active,
    ),
];

/// A (state, event) pair the machine's edge table does not carry —
/// the transition is rejected, never coerced onto a neighboring edge.
/// The persisted row is untouched (the caller surfaces the refusal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("illegal session transition: {from:?} cannot take {event:?}")]
pub struct IllegalSessionTransition {
    /// The state the transition was attempted from.
    pub from: SessionStatus,
    /// The event that state does not accept.
    pub event: SessionEvent,
}

impl SessionStatus {
    /// Every state, in the state machine's declaration order — the
    /// exhaustive-test helper.
    pub const ALL: [SessionStatus; 4] = [
        SessionStatus::LoggingIn,
        SessionStatus::Active,
        SessionStatus::Expired,
        SessionStatus::Aborted,
    ];

    /// The persisted code (the column's wire spelling).
    pub const fn code(self) -> &'static str {
        match self {
            SessionStatus::LoggingIn => "logging_in",
            SessionStatus::Active => "active",
            SessionStatus::Expired => "expired",
            SessionStatus::Aborted => "aborted",
        }
    }

    /// Applies one [`SessionEvent`] — the state machine's single
    /// entry point. The answer comes straight off the data-driven
    /// [`TRANSITIONS`] table; every (state, event) pair the table
    /// does not carry is rejected ([`IllegalSessionTransition`]) —
    /// the machine has no self-loops and no implicit edges.
    ///
    /// Window-scoped states participate like any other: the login
    /// flow applies `LoginSucceeded`/`LoginAbandoned` to the
    /// window-scoped `logging_in` value (the materialization then
    /// differs — an insert for `active`, no row for `aborted`, J4-E).
    pub fn transition(
        self,
        event: SessionEvent,
    ) -> Result<SessionStatus, IllegalSessionTransition> {
        for (from, table_event, to) in TRANSITIONS {
            if from == self && table_event == event {
                return Ok(to);
            }
        }
        Err(IllegalSessionTransition { from: self, event })
    }
}

impl std::fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl TryFrom<&str> for SessionStatus {
    type Error = UnknownSessionStatus;

    fn try_from(code: &str) -> Result<Self, Self::Error> {
        match code {
            "logging_in" => Ok(SessionStatus::LoggingIn),
            "active" => Ok(SessionStatus::Active),
            "expired" => Ok(SessionStatus::Expired),
            "aborted" => Ok(SessionStatus::Aborted),
            other => Err(UnknownSessionStatus {
                found: other.to_owned(),
            }),
        }
    }
}

/// A `status` cell that is not one of the four known codes — refused
/// rather than mapped (fail closed; see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown session status code: {found:?}")]
pub struct UnknownSessionStatus {
    /// The offending cell text.
    pub found: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The persisted vocabulary is exactly the domain model §2.2 state
    /// set, in snake_case — the wire spelling the page's i18n keys and
    /// the store's rows share.
    #[test]
    fn status_codes_match_the_state_machine() {
        let codes: Vec<&str> = SessionStatus::ALL.iter().map(|s| s.code()).collect();
        assert_eq!(codes, ["logging_in", "active", "expired", "aborted"]);
        // The round trip: every code parses back.
        for status in SessionStatus::ALL {
            assert_eq!(SessionStatus::try_from(status.code()), Ok(status));
        }
    }

    /// A foreign code is refused, never silently mapped.
    #[test]
    fn unknown_codes_are_refused() {
        assert!(SessionStatus::try_from("pending").is_err());
        assert!(SessionStatus::try_from("").is_err());
        assert!(SessionStatus::try_from("ACTIVE").is_err());
    }

    /// The serialized shape is the snake_case code (the TS union and
    /// the locale keys pin the same spelling).
    #[test]
    fn serialization_is_the_snake_case_code() {
        assert_eq!(
            serde_json::to_string(&SessionStatus::Active).expect("serializes"),
            "\"active\""
        );
        assert_eq!(
            serde_json::to_string(&SessionStatus::LoggingIn).expect("serializes"),
            "\"logging_in\""
        );
    }

    // -----------------------------------------------------------------
    // The transition machine (T 3.2, domain §2.2)
    // -----------------------------------------------------------------

    /// The four legal edges, exactly as the domain graph draws them —
    /// the data-driven table pins §2.2 verbatim (one row per edge, no
    /// self-loops, no duplicates, no extra edges).
    #[test]
    fn the_edge_table_is_exactly_the_domain_graph() {
        assert_eq!(
            TRANSITIONS,
            [
                // [登录成功/验证通过]
                (
                    SessionStatus::LoggingIn,
                    SessionEvent::LoginSucceeded,
                    SessionStatus::Active
                ),
                // [用户放弃/超时]
                (
                    SessionStatus::LoggingIn,
                    SessionEvent::LoginAbandoned,
                    SessionStatus::Aborted
                ),
                // [验证失败/平台踢下线]
                (
                    SessionStatus::Active,
                    SessionEvent::SessionInvalidated,
                    SessionStatus::Expired
                ),
                // [验证恢复]
                (
                    SessionStatus::Expired,
                    SessionEvent::SessionRecovered,
                    SessionStatus::Active
                ),
            ]
        );
    }

    /// The exhaustive (state × event) matrix: every pair either
    /// lands on the table's answer or is rejected — 状态转移表穷举.
    /// 4 states × 4 events = 16 pairs: 4 legal edges, 12 refusals.
    #[test]
    fn every_state_event_pair_is_either_the_table_or_refused() {
        // The expected answers, (from, event) → to. Everything not
        // listed here must be an `IllegalSessionTransition`.
        let legal: Vec<(SessionStatus, SessionEvent, SessionStatus)> = TRANSITIONS.to_vec();
        for from in SessionStatus::ALL {
            for event in SessionEvent::ALL {
                let answer = from.transition(event);
                match legal.iter().find(|(f, e, _)| *f == from && *e == event) {
                    Some((_, _, expected)) => {
                        assert_eq!(
                            answer,
                            Ok(*expected),
                            "{from:?} + {event:?} is a table edge"
                        );
                    }
                    None => {
                        assert_eq!(
                            answer,
                            Err(IllegalSessionTransition { from, event }),
                            "{from:?} + {event:?} must be rejected"
                        );
                    }
                }
            }
        }
        // The counts: exactly 4 legal pairs out of 16.
        let legal_count = SessionStatus::ALL
            .iter()
            .flat_map(|from| {
                SessionEvent::ALL
                    .iter()
                    .map(|event| from.transition(*event).is_ok())
            })
            .filter(|ok| *ok)
            .count();
        assert_eq!(legal_count, 4);
    }

    /// The refusal carries the offending pair (from, event) — the
    /// caller can surface *which* transition was illegal, and the
    /// row behind it is the caller's to leave untouched.
    #[test]
    fn refusals_name_the_offending_pair() {
        let refusal = SessionStatus::Aborted
            .transition(SessionEvent::LoginSucceeded)
            .expect_err("aborted accepts no event");
        assert_eq!(refusal.from, SessionStatus::Aborted);
        assert_eq!(refusal.event, SessionEvent::LoginSucceeded);
        // The window-scoped half: only the two login edges leave
        // `logging_in`, and nothing leaves `aborted` (a given-up
        // login restarts as a fresh attempt, never a resurrection).
        assert!(SessionStatus::LoggingIn
            .transition(SessionEvent::SessionInvalidated)
            .is_err());
        assert!(SessionStatus::Aborted
            .transition(SessionEvent::SessionRecovered)
            .is_err());
        // The persisted half: `active` only falls to `expired`, and
        // only `expired` recovers.
        assert!(SessionStatus::Active
            .transition(SessionEvent::LoginSucceeded)
            .is_err());
        assert_eq!(
            SessionStatus::Active.transition(SessionEvent::SessionInvalidated),
            Ok(SessionStatus::Expired)
        );
        assert_eq!(
            SessionStatus::Expired.transition(SessionEvent::SessionRecovered),
            Ok(SessionStatus::Active)
        );
    }
}
