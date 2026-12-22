//! Where a notification's action takes the user (FR-SH-12 "点击跳转对应页").
//!
//! The mapping is pure data — the destination of each notification kind and
//! the spelling the activation channel carries — so the jump is verified
//! offline (the phase package's "跳转路由 L3") independently of how a
//! platform reports the click. `app::notification::activate` is the single
//! entry that performs a resolved jump: raise the main window, then tell the
//! frontend which route to show.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave JumpTarget::argument: the activation channel's argument spelling is consumed by the desktop click routes (winrt's callback and the plugin-channel source); the mobile plugin channel reports no clicks (T 4.2's finding).
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

/// The page a notification sends the user to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum JumpTarget {
    /// The task center: run outcomes, failure reasons, retries.
    TaskCenter,
    /// The accounts page: a sign-in that needs the user.
    Accounts,
}

impl JumpTarget {
    /// Every target, in declaration order (the exhaustive tests walk this).
    #[cfg(test)]
    pub(crate) const ALL: [JumpTarget; 2] = [JumpTarget::TaskCenter, JumpTarget::Accounts];

    /// The frontend route the target navigates to (the hash router's path).
    pub(crate) fn route(self) -> &'static str {
        match self {
            JumpTarget::TaskCenter => "/tasks",
            JumpTarget::Accounts => "/accounts",
        }
    }

    /// The stable argument spelling the activation channel carries: the
    /// Windows click source names its targets through it (T 4.2b — each
    /// toast's `on_activated` callback, `winrt`). The round-trip test
    /// keeps it in step with the parser.
    pub(crate) fn argument(self) -> &'static str {
        match self {
            JumpTarget::TaskCenter => "tasks",
            JumpTarget::Accounts => "accounts",
        }
    }

    /// Parses an activation argument back into a target; `None` for any
    /// other text (an unknown argument never navigates).
    pub(crate) fn parse_argument(argument: &str) -> Option<Self> {
        match argument {
            "tasks" => Some(JumpTarget::TaskCenter),
            "accounts" => Some(JumpTarget::Accounts),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each target maps to the frontend route that owns the concern, and
    /// every target has one (FR-SH-12-H1: 任务中心 / 账号页).
    #[test]
    fn every_target_has_its_route() {
        assert_eq!(JumpTarget::TaskCenter.route(), "/tasks");
        assert_eq!(JumpTarget::Accounts.route(), "/accounts");
        for target in JumpTarget::ALL {
            assert!(target.route().starts_with('/'));
        }
    }

    /// The argument spelling round-trips for every target, and nothing
    /// else parses — an unknown or empty argument is not a jump.
    #[test]
    fn arguments_round_trip_and_reject_unknown_text() {
        for target in JumpTarget::ALL {
            assert_eq!(JumpTarget::parse_argument(target.argument()), Some(target));
        }
        for other in ["", "TASKS", "/tasks", "settings", "tasks extra"] {
            assert_eq!(JumpTarget::parse_argument(other), None, "{other:?}");
        }
    }
}
