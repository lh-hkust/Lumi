//! 免打扰 (do not disturb): whether the user may be disturbed right now.
//!
//! FR-SH-12 scopes system notifications to "遵从系统免打扰". Two things
//! make that true:
//!
//! * every notification the app sends is a standard-priority system
//!   notification — it never asks to break through (no alarm, reminder or
//!   critical urgency), so the platform's own do-not-disturb always
//!   governs its banner;
//! * [`SystemQuiet`] additionally asks the system whether now is a moment
//!   the user may not be disturbed, and while it is, the app holds the
//!   notification back altogether (the tray badge still updates — it is
//!   passive).
//!
//! The source is a trait so the decision is testable: the notification
//! matrix runs a fixed source, the app installs [`SystemQuiet`].
//!
//! ASSUMPTION (T 4.2): on Windows 11 the "do not disturb" toggle is
//! expected to report as [`UserState::Busy`] — the state focus assist's
//! "alarms only" reports — so the app holds the notification back. If a
//! build reports it as accepting instead, the platform's own
//! do-not-disturb still governs the toast's banner; only the record in the
//! notification center differs. To be confirmed on site.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave the 免打扰 Windows-era variants and their from_code parser: only the desktop diagnostics lane constructs them; the live mobile check reads the system's own DND through the same QuietSource trait.
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

/// Answers "may the user be disturbed now?"
pub trait QuietSource: Send + Sync + 'static {
    /// Whether 免打扰 holds at the moment of the call.
    fn is_quiet(&self) -> bool;
}

/// The production source: asks the system.
pub(crate) struct SystemQuiet;

impl QuietSource for SystemQuiet {
    fn is_quiet(&self) -> bool {
        system_is_quiet()
    }
}

/// The shell's answer to "may this user be notified now?" — the states a
/// desktop reports about the user's presence and activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserState {
    /// No user is logged on.
    NotPresent,
    /// A full-screen application is running, or focus assist is set to
    /// alarms only.
    Busy,
    /// A full-screen Direct3D application is running.
    FullScreen,
    /// The user is giving a presentation.
    Presentation,
    /// Nothing special is going on: notifications may be shown.
    Accepts,
    /// The quiet time after a new user account is created.
    QuietTime,
    /// The platform's remaining documented state (an app-specific mode).
    App,
    /// A value this build does not know.
    Unknown,
}

impl UserState {
    /// Maps the shell's numeric state to the enum.
    pub(crate) fn from_code(code: i32) -> Self {
        match code {
            1 => Self::NotPresent,
            2 => Self::Busy,
            3 => Self::FullScreen,
            4 => Self::Presentation,
            5 => Self::Accepts,
            6 => Self::QuietTime,
            7 => Self::App,
            _ => Self::Unknown,
        }
    }

    /// Whether a notification now would disturb the user: every state the
    /// system reports as "not now" is quiet. The accepting state and the
    /// states this build cannot classify are not — an unreadable answer
    /// never silences a notification the user asked for.
    pub(crate) fn is_quiet(self) -> bool {
        matches!(
            self,
            Self::NotPresent | Self::Busy | Self::FullScreen | Self::Presentation | Self::QuietTime
        )
    }
}

/// Whether the system reports a quiet moment; `false` when it cannot say.
pub(crate) fn system_is_quiet() -> bool {
    system_state().is_some_and(UserState::is_quiet)
}

/// The system's state on this platform, when it reports one.
#[cfg(windows)]
fn system_state() -> Option<UserState> {
    windows::query_notification_state().map(UserState::from_code)
}

/// Platforms without a supported "may I notify" query: the system's
/// do-not-disturb governs the notification banner itself.
#[cfg(not(windows))]
fn system_state() -> Option<UserState> {
    None
}

/// Windows: `SHQueryUserNotificationState` (shell32) — the shell's own
/// answer for notification senders.
#[cfg(windows)]
mod windows {
    #[link(name = "shell32")]
    extern "system" {
        fn SHQueryUserNotificationState(pqs: *mut i32) -> i32;
    }

    /// The state code when the query succeeds (`S_OK`).
    pub(super) fn query_notification_state() -> Option<i32> {
        let mut value: i32 = 0;
        // SAFETY: `value` is a valid, exclusive out-pointer for the call's
        // duration; the function takes no other argument and has no
        // further preconditions.
        let result = unsafe { SHQueryUserNotificationState(&mut value) };
        (result == 0).then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every documented state code maps to its own variant, and anything
    /// else is unknown — never a silent guess.
    #[test]
    fn state_codes_map_to_their_variants() {
        let expected = [
            (1, UserState::NotPresent),
            (2, UserState::Busy),
            (3, UserState::FullScreen),
            (4, UserState::Presentation),
            (5, UserState::Accepts),
            (6, UserState::QuietTime),
            (7, UserState::App),
        ];
        for (code, state) in expected {
            assert_eq!(UserState::from_code(code), state);
        }
        for other in [0, 8, -1, i32::MAX] {
            assert_eq!(UserState::from_code(other), UserState::Unknown);
        }
    }

    /// Quiet is exactly the set of states the system reports as "not
    /// now"; accepting, app-specific and unknown states are not quiet.
    #[test]
    fn only_the_do_not_disturb_states_are_quiet() {
        for quiet in [
            UserState::NotPresent,
            UserState::Busy,
            UserState::FullScreen,
            UserState::Presentation,
            UserState::QuietTime,
        ] {
            assert!(quiet.is_quiet(), "{quiet:?}");
        }
        for awake in [UserState::Accepts, UserState::App, UserState::Unknown] {
            assert!(!awake.is_quiet(), "{awake:?}");
        }
    }

    /// The system query runs and answers with a documented code (whatever
    /// this machine's current state is) — or reports nothing, which is
    /// not quiet.
    #[test]
    fn the_system_query_answers_a_documented_state() {
        match system_state() {
            Some(state) => assert_ne!(state, UserState::Unknown, "an undocumented state code"),
            None => assert!(!system_is_quiet()),
        }
    }
}
