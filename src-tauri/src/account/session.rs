//! The Session state vocabulary (T 3.1 / FR-AC-04, domain model §2.2).
//!
//! The Account aggregate's `status` column stores exactly one of these
//! values — the login-state machine's full state set:
//!
//! ```text
//! logging_in ──▶ active ◀─恢复─ expired
//!      │            │
//!      ▼            ▼ (验证失败/平台踢下线)
//!   aborted      expired
//! ```
//!
//! **Scope split (T 3.1 ↔ T 3.2/T 3.3)**: T 3.1 owns the *storage* of
//! the state value — the column, the enum, the wire spelling — and
//! writes only the states its own flows produce (`active` from the
//! login landing; `logging_in`/`aborted` stay window-scoped and never
//! reach the database, per J4-E). The *transition semantics* (which
//! edges are legal, the `expired` entry/exit rules of ACC-01/02) land
//! with T 3.2's state machine and T 3.3's maintenance — this module
//! deliberately carries no transition logic, only the vocabulary.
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
}
