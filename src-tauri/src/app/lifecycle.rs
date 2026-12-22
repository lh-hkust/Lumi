//! The app's lifecycle state (T 6.3 / FR-MD-03-A3) — the mobile shell's
//! "is the app in the foreground" fact.
//!
//! # Why this module exists
//!
//! The notification foreground gate (the third of the four, see
//! `app::notification::dispatch`'s docs) asks one question: *is the user
//! watching the app right now?* The desktop shell answers with the main
//! window's keyboard focus — a fact the window system owns. A mobile
//! shell has a different notion of "the user is away": the app itself is
//! backgrounded (the OS paused the activity — nothing of the app is
//! visible), which is the phase ruling's wording 前台闸移动重定义（app
//! 生命周期前后台）. Tauri's event loop surfaces exactly that fact: on
//! Android, tao maps `onPause` to [`tauri::WindowEvent::Suspended`] and
//! `onResume` to [`tauri::WindowEvent::Resumed`] (observed in the wry /
//! tao 0.38 sources pinned by the lockfile), and the app assembly's
//! window-event router (the `cfg(not(desktop))` arm added by T 6.3)
//! records those into this managed state.
//!
//! # The state's contract
//!
//! * **Foreground is the boot default**: a launching app is foreground
//!   by definition (the activity resumes before any event can arrive).
//! * **Suspended → background, Resumed → foreground**: the router arms
//!   are idempotent — a duplicate event writes the same fact and costs
//!   nothing.
//! * **A missing state reads as foreground**: a consumer consulting the
//!   state before the wiring installed it (impossible in the assembled
//!   app — `init` manages it before any engine or notification lane
//!   starts — but honest for a degraded assembly) reads foreground, the
//!   *conservative direction for the notification gate*: the foreground
//!   gate holds notifications **back** while the user watches, so an
//!   unknown state must not silently start sending them.
//! * **The gate's semantics are untouched**: the four-gate decision
//!   (`dispatch::gate`, the pure function over `Moment`) is
//!   byte-identical — this module only replaces the *fact source* of the
//!   `watching` field on the mobile shell (the desktop shell still reads
//!   the window focus; see `dispatch::watching_now`'s cfg arms, the
//!   assembly-layer gate D1 ① allows).
//!
//! # The clipboard lane's mobile note (FR-MD-03)
//!
//! The same lifecycle fact governs why the clipboard listener needs no
//! mobile change: Android 10+ denies background clipboard *reads* to
//! every app, so a backgrounded listener's read simply answers nothing —
//! the no-fight rule (`app::clipboard`'s focus check) plus the OS's own
//! restriction keep the smart bar's foreground-paste semantics the
//! compliant shape (the task's 剪贴板前台读取语义合规 ruling; the comment
//! is pinned in `app::clipboard`'s module docs).

use std::sync::atomic::{AtomicBool, Ordering};

/// The app's foreground/background state, as the event loop reported it.
///
/// One `AtomicBool` the window-event router writes (Suspended/Resumed,
/// the mobile event pair) and the notification gate reads — no lock, no
/// channel: the fact is a single bit whose writes and reads are both
/// cheap and racy-tolerant (a gate reading mid-transition sees either
/// the old or the new truth, both of which are a correct answer for
/// "right now").
#[derive(Debug)]
pub struct AppLifecycle {
    /// Whether the app is in the foreground. **Defaults to `true`** —
    /// a launching app is foreground by definition, and the missing-state
    /// read (see the module docs) must err toward holding notifications
    /// back, never toward sending them.
    foreground: AtomicBool,
}

impl Default for AppLifecycle {
    /// Foreground by default — the launching-app truth and the
    /// missing-state conservative read (see the struct docs).
    fn default() -> Self {
        Self {
            foreground: AtomicBool::new(true),
        }
    }
}

impl AppLifecycle {
    /// Whether the app is in the foreground right now.
    pub fn is_foreground(&self) -> bool {
        self.foreground.load(Ordering::Acquire)
    }

    /// Records the app entering the background (`WindowEvent::Suspended`).
    pub fn mark_suspended(&self) {
        self.foreground.store(false, Ordering::Release);
    }

    /// Records the app returning to the foreground
    /// (`WindowEvent::Resumed`).
    pub fn mark_resumed(&self) {
        self.foreground.store(true, Ordering::Release);
    }
}

/// Installs the lifecycle state as managed state — the app wiring's
/// step, once per process, before any event can arrive (the mobile
/// assembly arm; the desktop shell never manages it, its watching fact
/// being the window focus).
#[cfg(not(desktop))]
pub(crate) fn init<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    app.manage(AppLifecycle::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boot default is foreground (a launching app is foreground; the
    /// missing-state read errs toward holding notifications back).
    #[test]
    fn a_fresh_state_reads_foreground() {
        assert!(AppLifecycle::default().is_foreground());
    }

    /// The event pair flips the fact, idempotently — a duplicate
    /// Suspended or Resumed writes the same bit.
    #[test]
    fn suspend_and_resume_flip_the_fact_idempotently() {
        let state = AppLifecycle::default();
        state.mark_suspended();
        assert!(!state.is_foreground(), "suspended → background");
        state.mark_suspended();
        assert!(
            !state.is_foreground(),
            "a duplicate suspend changes nothing"
        );
        state.mark_resumed();
        assert!(state.is_foreground(), "resumed → foreground");
        state.mark_resumed();
        assert!(state.is_foreground(), "a duplicate resume changes nothing");
    }
}
