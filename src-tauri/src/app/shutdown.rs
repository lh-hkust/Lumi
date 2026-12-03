//! Pre-exit confirmation interface.
//!
//! Phase 0 keeps Tauri's default lifecycle: closing the main window exits
//! the process (close-to-tray is T 0.4). No background jobs exist yet, so
//! [`AlwaysAllowExit`] — the default guard — always allows exit. Later
//! phases swap in a guard that settles in-flight downloads or prompts the
//! user before the process terminates.

/// Decides whether the process may exit right now.
///
/// Consulted on the exit path; implementations must stay cheap and
/// non-blocking. Returning `false` means "settle in-flight work (or ask
/// the user), then ask again" — never that exit is forbidden forever.
pub trait ExitGuard {
    /// `true` when the process may terminate immediately.
    fn may_exit_now(&self) -> bool;
}

/// Phase-0 default guard: no background jobs exist yet, so exit is always
/// allowed. The tray exit path (T 0.4) installs a real guard later.
pub struct AlwaysAllowExit;

impl ExitGuard for AlwaysAllowExit {
    fn may_exit_now(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 0 has no background jobs, so the default guard never blocks
    /// exit: window close → immediate exit stays the default behavior.
    #[test]
    fn phase0_default_guard_always_allows_exit() {
        assert!(AlwaysAllowExit.may_exit_now());
    }
}
