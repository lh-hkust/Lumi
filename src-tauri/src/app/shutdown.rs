//! Pre-exit confirmation interface.
//!
//! Every explicit quit path — the tray menu's 退出 item, and window close
//! when `shell.close_behavior` is `"exit"` (T 0.4 wiring) — routes through
//! [`request_exit`], so the exit guard runs in exactly one place. Phase 0
//! has no background jobs, so [`AlwaysAllowExit`] — the default guard —
//! always allows exit. Later phases swap in a guard that settles in-flight
//! downloads or prompts the user before the process terminates.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave request_exit: the close-to-tray decision path is the desktop caller (the tray's close handling); a mobile close goes through the system's own app lifecycle.
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use tauri::{AppHandle, Runtime};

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
/// allowed.
pub struct AlwaysAllowExit;

impl ExitGuard for AlwaysAllowExit {
    fn may_exit_now(&self) -> bool {
        true
    }
}

/// Requests process exit through the guard.
///
/// Direct-callable (the tray menu handler only forwards here); with the
/// Phase-0 guard the request always proceeds to [`AppHandle::exit`] — the
/// process ends with code 0. A guarding `false` is logged and defers the
/// exit until the guard allows it; unreachable until a real guard lands.
pub(crate) fn request_exit<R: Runtime>(app: &AppHandle<R>) {
    let guard = AlwaysAllowExit;
    if guard.may_exit_now() {
        tracing::info!("exit requested; the exit guard allows it, terminating");
        app.exit(0);
    } else {
        tracing::warn!("exit requested; the exit guard deferred it until in-flight work settles");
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
