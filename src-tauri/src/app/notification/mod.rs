//! System notifications (T 4.2 / FR-SH-12) — the Shell's channel to the
//! user when the main window is out of sight.
//!
//! The application has two ways to reach the user, and they do different
//! jobs (`interaction/feedback-and-progress.md`): the in-app toast is for
//! what the user is looking at right now; the system notification is for
//! what happened while they were not. This module owns the second. It
//! notifies three kinds of event (FR-SH-12): a run archived new works, a
//! run left works uncompleted, and a sign-in expired.
//!
//! * [`questions`] — the **three questions as a construction-time
//!   constraint**: a notification is delivered only as a
//!   `NotificationRequest`, which exists only after its author answered
//!   "does the user need to know? do they need to know now? what should
//!   they do?" — unanswered, it does not compile;
//! * [`policy`] — the `run_finished` → notification mapping as one pure
//!   decision, including the 免打扰 hold and FB-06's conditional merge
//!   with the sign-in-expired notification;
//! * [`session`] — the sign-in-expired notification (`session_expired` →
//!   one notification per account per expiry) and the record of which
//!   expiries were told;
//! * [`texts`] — the copy, from the frontend's locale files;
//! * [`route`] — where a notification's action takes the user;
//! * [`quiet`] — 免打扰: whether the user may be disturbed right now;
//! * [`dispatch`] — the four gates every notification passes (the three
//!   questions, the notification switch, the foreground, 免打扰), the
//!   platform channel, and the click semantics (`dispatch::perform_click`,
//!   T 4.2b / FR-SH-12-H1: wake the app, route to the notification's own
//!   destination);
//! * [`winrt`] — the Windows channel (T 4.2b): the tauri-winrt-notification
//!   toast under the app's own AUMID, whose in-process `on_activated`
//!   callback delivers the click.
//!
//! **Sending a notification from another Shell module** (T 4.1's lane):
//! answer the three questions through
//! [`questions::NotificationBuilder`], word the copy for
//! [`dispatch::ui_language`], then `await [`dispatch::notify`]`(app,
//! request) — its answer says whether the notification was handed to the
//! system. That is the only door to the system channel. The module takes
//! no type from the account context: whoever forwards an account event
//! builds a [`session::SessionExpired`] for it.
//!
//! The application-internal toast (`src/components/app/app-toast.tsx`) is
//! untouched by this module; nothing here replaces it.

pub(crate) mod dispatch;
pub(crate) mod policy;
pub(crate) mod questions;
pub(crate) mod quiet;
pub(crate) mod route;
pub(crate) mod session;
pub(crate) mod texts;
#[cfg(windows)]
pub(crate) mod winrt;

#[cfg(test)]
pub(crate) mod test_support;

use std::sync::Arc;

use tauri::Manager;

#[cfg(not(windows))]
use dispatch::ActivationSource;
use dispatch::NotificationSink;
use session::ExpiryNotices;

/// Installs the notification channel and its state as managed state — the
/// app wiring's step, once per process, before any event can arrive.
///
/// * the channel: the platform's system notification — on Windows the
///   tauri-winrt-notification toast ([`winrt::WinRtToastSink`], T 4.2b /
///   FR-SH-12-H1: each toast's baked-in `on_activated` callback delivers
///   the click, routed through `dispatch::perform_click`), elsewhere
///   tauri-plugin-notification ([`dispatch::SystemSink`], whose desktop
///   channel reports no clicks — T 4.2's finding);
/// * 免打扰: the system's own answer ([`quiet::SystemQuiet`]);
/// * FB-06's record of the sign-in expiries that were told
///   ([`ExpiryNotices`]);
/// * the activation source: elsewhere [`dispatch::UnreportedActivations`]
///   — the plugin's desktop channel reports no clicks, so
///   [`dispatch::activate`] waits for the source a later decision plugs
///   in there (on Windows the toast itself is the source, so none is
///   installed).
///
/// The task table the merge reads a run's account binding from is managed
/// by the engine wiring (`app::init_engine_state`), which owns the table.
pub(crate) fn init(app: &tauri::AppHandle<tauri::Wry>) {
    #[cfg(windows)]
    {
        app.manage(Arc::new(winrt::WinRtToastSink(app.clone())) as Arc<dyn NotificationSink>);
    }
    #[cfg(not(windows))]
    {
        app.manage(Arc::new(dispatch::SystemSink(app.clone())) as Arc<dyn NotificationSink>);
        let handle = app.clone();
        Arc::new(dispatch::UnreportedActivations).watch(Arc::new(move |argument| {
            dispatch::activate(&handle, argument);
        }));
    }
    app.manage(Arc::new(quiet::SystemQuiet) as Arc<dyn quiet::QuietSource>);
    app.manage(ExpiryNotices::default());
}
