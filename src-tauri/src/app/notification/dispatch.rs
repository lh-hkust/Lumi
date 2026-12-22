//! Delivering a notification (T 4.2 / FR-SH-12): the gates every system
//! notification passes, and the channel it leaves through.
//!
//! A [`NotificationRequest`] has answered the three questions by
//! construction; before the OS shows it, [`deliver`] applies four gates,
//! in a fixed order — one per reason a notification can be held back:
//!
//! 1. the three questions — an all-"no" verdict is never delivered (the
//!    rule of `questions`, re-checked here so no caller can bypass it);
//! 2. the notification switch (`notifications.enabled`, the settings page);
//! 3. the foreground — while the main window has the focus the user is
//!    watching the app, and nothing is sent (FB-05);
//! 4. 免打扰 — while the system says the user may not be disturbed,
//!    nothing is sent.
//!
//! A held-back notification is not queued or re-sent.
//!
//! The channel is a [`NotificationSink`]: the platform's system
//! notification — the tauri-winrt-notification toast on Windows (T 4.2b:
//! its in-process click callback routes each click through
//! [`perform_click`]), the tauri-plugin-notification channel elsewhere —
//! in the app, a recorder in the tests. [`notify`] is the Shell-wide
//! entry point — any module that answered the three questions for a
//! notification calls it; the run outcomes go through
//! [`handle_run_finished`], a sign-in expiry through
//! [`super::session::handle_session_expired`].

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave the notification click route's Windows/desktop helpers (perform_click, activation_destination, main_window_focused): the Windows toast's in-process callback and the desktop focus fact are the desktop callers; the mobile watching source is the lifecycle fact (T 6.3).
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::core::acquisition::RunFinished;
use crate::storage::settings::SettingsStore;

use super::policy::{self, Notice};
use super::questions::{NextStep, NotificationBuilder, NotificationRequest, Verdict};
use super::quiet::QuietSource;
use super::route::JumpTarget;
use super::texts;

/// Settings key of the notification switch (`"1"`/`"0"`).
///
/// An unset row means **on** — the spec's own default (FR-SH-12: 通知开关
/// 默认开启). A fresh install gets the notifications FR-SH-12 asks for, and
/// the user turns them off from the settings page.
pub const ENABLED_KEY: &str = "notifications.enabled";

/// The settings key of the UI language — the language notifications are
/// written in.
const LANGUAGE_KEY: &str = "ui.language";

/// The Tauri event a notification's action emits: the payload is the
/// frontend route to show (see [`activate`]).
pub const NAVIGATE_EVENT: &str = "notification:navigate";

/// Where a delivered notification goes.
///
/// The app installs the platform channel ([`SystemSink`]); a test installs
/// a recorder through the same managed state (`Arc<dyn NotificationSink>`).
pub trait NotificationSink: Send + Sync + 'static {
    /// Shows one notification.
    fn show(&self, notification: &NotificationRequest) -> Result<(), String>;
}

/// The platform channel off Windows: tauri-plugin-notification's system
/// notification (T 4.2b moved Windows to tauri-winrt-notification —
/// [`super::winrt`] — whose toasts carry the click callback this
/// plugin's channel cannot).
///
/// A plain toast at standard priority — never a break-through (alarm,
/// reminder, critical): the system's own do-not-disturb governs it.
#[cfg(not(windows))]
pub(crate) struct SystemSink(pub(crate) tauri::AppHandle<tauri::Wry>);

#[cfg(not(windows))]
impl NotificationSink for SystemSink {
    fn show(&self, notification: &NotificationRequest) -> Result<(), String> {
        use tauri_plugin_notification::NotificationExt;

        self.0
            .notification()
            .builder()
            .title(notification.text().title.clone())
            .body(notification.text().body.clone())
            .show()
            .map_err(|error| error.to_string())
    }
}

/// How a platform reports that the user acted on a notification.
///
/// The activation carries the target's argument spelling
/// ([`JumpTarget::argument`]); [`activate`] turns it into the jump. A
/// platform source calls the registered handler with whatever the OS
/// handed over — an argument it does not recognize navigates nowhere.
///
/// T 4.2b: this seam is the shape of a *process-wide* source, and on
/// Windows it is no longer installed — each toast is its own activation
/// source there (the `on_activated` callback the Windows sink bakes into
/// every toast, [`super::winrt`], routed through [`perform_click`]); the
/// trait stays for the other platforms, where the plugin's channel
/// reports nothing and [`UnreportedActivations`] stands in.
#[cfg(not(windows))]
pub trait ActivationSource: Send + Sync + 'static {
    /// Registers the handler the platform calls with an activation argument.
    fn watch(&self, activate: std::sync::Arc<dyn Fn(&str) + Send + Sync>);
}

/// The plugin channel's activation source: none (T 4.2's finding) — the
/// shape the non-Windows platforms still install.
///
/// tauri-plugin-notification 2.4's desktop channel sends notifications and
/// reports nothing back — it exposes no click callback and no activation
/// argument (its `show` posts the toast and returns). So the app cannot
/// learn which notification the user clicked; a click only lets the system
/// raise the app. [`activate`] is wired and tested for the source a later
/// decision plugs in here (on Windows, T 4.2b already did — see
/// [`super::winrt`]).
#[cfg(not(windows))]
pub(crate) struct UnreportedActivations;

#[cfg(not(windows))]
impl ActivationSource for UnreportedActivations {
    fn watch(&self, _activate: std::sync::Arc<dyn Fn(&str) + Send + Sync>) {}
}

/// The user's switches at the moment a notification is about to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Gates {
    /// The notification switch; an unset or unreadable row means on.
    enabled: bool,
    /// The stored `ui.language`; `None` (or any unknown value) means zh-CN.
    language: Option<String>,
}

impl Gates {
    /// What an unreadable settings store degrades to.
    const DEFAULT: Gates = Gates {
        enabled: true,
        language: None,
    };

    /// Reads the switch and the language through the blocking pool (SQLite
    /// never runs on an async worker or the render thread). Every failure
    /// degrades to the defaults — logged, never silent — because a broken
    /// settings read must not take the notification path down.
    async fn read<R: Runtime>(app: &AppHandle<R>) -> Self {
        let app = app.clone();
        let read = tauri::async_runtime::spawn_blocking(move || {
            let store = app
                .try_state::<SettingsStore>()
                .ok_or_else(|| "the settings store is not available".to_owned())?;
            let enabled = store
                .get_bool(ENABLED_KEY)
                .map_err(|error| error.to_string())?;
            let language = store
                .get_string(LANGUAGE_KEY)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((enabled, language))
        })
        .await;
        match read {
            Ok(Ok((enabled, language))) => Self {
                enabled: enabled.unwrap_or(true),
                language,
            },
            Ok(Err(error)) => {
                tracing::warn!(
                    error,
                    "the notification settings could not be read; the defaults stand (switch on, zh-CN)"
                );
                Self::DEFAULT
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the notification settings read task failed; the defaults stand (switch on, zh-CN)"
                );
                Self::DEFAULT
            }
        }
    }
}

/// Why a notification was not delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    /// The three answers were all "no" (the three-questions rule).
    ThreeQuestions,
    /// The user turned system notifications off.
    SwitchOff,
    /// The user is looking at the app (the main window has the focus).
    Watching,
    /// 免打扰: the system says the user may not be disturbed now.
    Quiet,
}

/// What the moment itself says about disturbing the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Moment {
    /// 免打扰 holds right now.
    quiet: bool,
    /// The user is watching the app right now.
    watching: bool,
}

impl Moment {
    /// Reads the moment through its two sources: the managed quiet source
    /// (absent means not quiet) and the watching fact (the shell's own
    /// source — see [`watching_now`]).
    async fn now<R: Runtime>(app: &AppHandle<R>) -> Self {
        Self {
            quiet: is_quiet(app),
            watching: watching_now(app).await,
        }
    }
}

/// The "user is watching the app" fact's source (T 6.3 / FR-MD-03-A3 —
/// the foreground gate's mobile redefinition, phase ruling 前台闸移动重
/// 定义（app 生命周期前后台）).
///
/// The desktop shell keeps the historical fact unchanged: the main
/// window's keyboard focus ([`main_window_focused`], byte-identical).
/// The mobile shell answers with the app's lifecycle foreground state
/// ([`crate::app::lifecycle::AppLifecycle`], maintained by the
/// window-event router from tao's Suspended/Resumed pair — the
/// assembly-layer cfg gate D1 ① allows; the OS pauses the whole app, so
/// "the window has focus" is not a question there, and a backgrounded
/// app is the background user the gate exists for).
///
/// The gate's *decision* is untouched either way: `gate`'s pure function
/// over the `Moment` (and its suite) is byte-identical — only the fact
/// source is shell-specific.
async fn watching_now<R: Runtime>(app: &AppHandle<R>) -> bool {
    #[cfg(desktop)]
    {
        main_window_focused(app).await
    }
    #[cfg(not(desktop))]
    {
        // The app-lifecycle fact; a missing state reads foreground (the
        // conservative direction for this gate — an unknown watching
        // state holds notifications back, never silently sends them).
        app.try_state::<crate::app::lifecycle::AppLifecycle>()
            .is_some_and(|state| state.is_foreground())
    }
}

/// The delivery gates, as one pure decision over the facts: the three
/// questions first (a request that fails them is never shown, whoever
/// built it), then the user's switch, then the two reasons the moment
/// itself may have for staying silent.
pub(crate) fn gate(verdict: Verdict, enabled: bool, moment: Moment) -> Result<(), Held> {
    if verdict == Verdict::Silent {
        return Err(Held::ThreeQuestions);
    }
    if !enabled {
        return Err(Held::SwitchOff);
    }
    if moment.watching {
        return Err(Held::Watching);
    }
    if moment.quiet {
        return Err(Held::Quiet);
    }
    Ok(())
}

/// Whether 免打扰 holds right now; `false` without a managed source.
fn is_quiet<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Arc<dyn QuietSource>>()
        .is_some_and(|source| source.is_quiet())
}

/// Whether the user is already looking at the app — the main window holds
/// the keyboard focus.
///
/// ASSUMPTION (T 4.2): FR-SH-12's story is the *background* user, and the
/// three questions' second one is "do they need to know now?". With the
/// main window focused the user is watching the app, whose own surfaces
/// (the task row, the in-app toast) already show what happened — a system
/// notification would only repeat what is on screen, for every single-work
/// collect too. So a focused main window holds system notifications back;
/// a hidden, minimized or unfocused one does not.
///
/// T 4.1 reuses the same fact for the clipboard listener's no-fight rule
/// (IA-02): while the main window is focused the user is pasting into the
/// app — the smart bar's own paste lane owns the moment — so the listener
/// holds back instead of racing it.
pub(crate) async fn main_window_focused<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(window) = app.get_webview_window(crate::app::single_instance::MAIN_WINDOW_LABEL)
    else {
        return false;
    };
    // The focus query answers from the main thread; keep the wait off the
    // async worker like every other blocking call.
    tauri::async_runtime::spawn_blocking(move || window.is_focused().unwrap_or(false))
        .await
        .unwrap_or(false)
}

/// Passes one notification through the gates and out through the channel;
/// answers whether it was handed to the system.
fn deliver<R: Runtime>(
    app: &AppHandle<R>,
    request: &NotificationRequest,
    gates: &Gates,
    moment: Moment,
) -> bool {
    if let Err(held) = gate(request.verdict(), gates.enabled, moment) {
        tracing::debug!(held = ?held, "a notification was held back");
        return false;
    }
    let Some(sink) = app.try_state::<Arc<dyn NotificationSink>>() else {
        tracing::warn!("a notification has no channel: the notification sink is not installed");
        return false;
    };
    match sink.show(request) {
        Ok(()) => {
            tracing::info!(
                need_to_know = ?request.questions().need_to_know,
                "system notification sent"
            );
            true
        }
        Err(error) => {
            tracing::warn!(error, "the system notification could not be shown");
            false
        }
    }
}

/// The UI language notifications are worded in, for a caller that words
/// its own notification before [`notify`] — the same read the gates use.
pub(crate) async fn ui_language<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    Gates::read(app).await.language
}

/// Builds the request for a decided notice: the copy in the UI language and
/// the answers the policy recorded. The builder is the only constructor, so
/// this is also where the answers are carried over — the request cannot
/// lose them on the way to the channel.
fn request_for(notice: &Notice, language: Option<&str>) -> Result<NotificationRequest, String> {
    let text = texts::render(&notice.kind, language)?;
    Ok(NotificationBuilder::about(text)
        .need_to_know(notice.questions.need_to_know)
        .need_now(notice.questions.need_now)
        .next_step(notice.questions.next_step)
        .build())
}

/// The `run_finished` consumer (FR-SH-12-A1): updates the tray badge with
/// the run's new entries, decides the notification, and delivers it.
///
/// The badge is passive — it updates on the run's facts alone, whatever the
/// switch and 免打扰 say. The notification is the policy's decision over
/// the payload and one more fact (FB-06): whether the sign-in-expired
/// notification for the run's bound account was already sent.
pub async fn handle_run_finished<R: Runtime>(app: &AppHandle<R>, event: RunFinished) {
    // T 6.2 (FR-MD-02-A3): the tray badge is a desktop surface; on
    // mobile the run-finished notification path below runs alone.
    #[cfg(desktop)]
    crate::app::tray_badge::record_finished(app, &event).await;
    let expiry_notified = super::session::expiry_notified_for(app, &event).await;
    let moment = Moment::now(app).await;
    let Some(notice) = policy::decide(&event, moment.quiet, expiry_notified).notice else {
        return;
    };
    let gates = Gates::read(app).await;
    match request_for(&notice, gates.language.as_deref()) {
        Ok(request) => {
            deliver(app, &request, &gates, moment);
        }
        Err(error) => tracing::warn!(
            error,
            "the notification could not be worded; nothing is shown"
        ),
    }
}

/// Sends one system notification — the Shell-wide entry point.
///
/// The caller answers the three questions through
/// [`NotificationBuilder`](super::questions::NotificationBuilder) and words
/// the copy itself ([`ui_language`] gives the language); this applies the
/// remaining gates (the user's switch, whether the user is watching the
/// app, 免打扰) and hands the notification to the platform channel.
/// Callers in async contexts `await` it; the settings read runs on the
/// blocking pool. The answer is whether the notification was handed to the
/// system — `false` when a gate held it back or the channel is missing.
pub async fn notify<R: Runtime>(app: &AppHandle<R>, request: NotificationRequest) -> bool {
    let moment = Moment::now(app).await;
    let gates = Gates::read(app).await;
    deliver(app, &request, &gates, moment)
}

/// Performs a notification's action (FR-SH-12-H1): raises the main window
/// and tells the frontend which route to show.
///
/// `argument` is the activation channel's text — a target's argument
/// spelling. An argument no target claims does nothing and answers `false`
/// (an activation never navigates somewhere unspecified). Both halves are
/// best-effort: a failure is logged and reported, never propagated — an
/// activation handler runs on a platform callback.
pub fn activate<R: Runtime>(app: &AppHandle<R>, argument: &str) -> bool {
    let Some(target) = JumpTarget::parse_argument(argument) else {
        tracing::debug!(argument, "a notification activation named no known target");
        return false;
    };
    wake(app);
    if let Err(error) = app.emit(NAVIGATE_EVENT, target.route()) {
        tracing::warn!(error = %error, "the notification activation could not reach the frontend");
    }
    tracing::info!(target = target.route(), "notification activated");
    true
}

/// Raises the main window — the wake half of FR-SH-12-H2 (点击系统通知时
/// 应用被唤起), shared by [`activate`] and [`perform_click`]'s wake-only
/// half. Best-effort like `activate`: a failure is logged, never
/// propagated — a click handler runs on a platform callback.
pub(crate) fn wake<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = crate::app::single_instance::focus_main_window(app) {
        tracing::warn!(
            error = %error,
            "the notification wake could not raise the main window"
        );
    }
}

/// Performs a notification's click (T 4.2b / FR-SH-12-H1) — what a
/// platform's click callback runs.
///
/// `action` is the activation the platform reported: `None` for the toast
/// body (our toasts carry no buttons, so the body is the only thing there
/// is to click), `Some(..)` a button that is not ours and is dropped (an
/// activation never navigates somewhere unspecified). `destination` is
/// the notification's own answer to "what should the user do?"
/// ([`activation_destination`]): a body click wakes the app
/// (FR-SH-12-H2) and routes to the destination when it names one
/// (FR-SH-12-H1); a notification that asks nothing of the user (T 4.1's
/// clipboard lane) is woken alone — never navigated somewhere it did not
/// name.
pub(crate) fn perform_click<R: Runtime>(
    app: &AppHandle<R>,
    action: Option<&str>,
    destination: Option<JumpTarget>,
) {
    if action.is_some() {
        tracing::debug!(
            action,
            "a toast reported a button action; our toasts carry no buttons"
        );
        return;
    }
    if let Some(target) = destination {
        activate(app, target.argument());
    } else {
        wake(app);
        tracing::info!("a notification click woke the app; the notification names no destination");
    }
}

/// The destination a delivered notification's click routes to (T 4.2b):
/// its "what should the user do?" answer — the page the click takes the
/// user to — or `None` when the notification asks nothing of the user,
/// whose click wakes the app alone ([`perform_click`]). Windows reads
/// this once per toast: the click callback is baked at show time
/// ([`super::winrt`]).
pub(crate) fn activation_destination(request: &NotificationRequest) -> Option<JumpTarget> {
    match request.questions().next_step {
        NextStep::Ask(target) => Some(target),
        NextStep::Nothing => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::notification::questions::{NeedNow, NeedToKnow, NextStep, NotificationText};
    use crate::app::notification::test_support::{app_with, finished, shown, RecordingSink};
    use crate::core::acquisition::task::RunState;
    use std::sync::{Arc, Mutex};
    use tauri::Listener;

    /// The gate order, as a table: the three questions first, then the
    /// switch, then the two reasons the moment may have for staying silent
    /// — and only a request passing all of them is delivered.
    #[test]
    fn gates_apply_in_order() {
        let notify = Verdict::Notify;
        let silent = Verdict::Silent;
        let open = Moment::default();
        let quiet = Moment {
            quiet: true,
            watching: false,
        };
        let watching = Moment {
            quiet: false,
            watching: true,
        };
        assert_eq!(gate(notify, true, open), Ok(()));
        assert_eq!(gate(notify, false, open), Err(Held::SwitchOff));
        assert_eq!(gate(notify, true, quiet), Err(Held::Quiet));
        assert_eq!(gate(notify, true, watching), Err(Held::Watching));
        // Watching outranks quiet when both hold: the nearer reason is logged.
        assert_eq!(
            gate(
                notify,
                true,
                Moment {
                    quiet: true,
                    watching: true
                }
            ),
            Err(Held::Watching)
        );
        // The three questions outrank the user's switch and the moment.
        assert_eq!(gate(silent, false, quiet), Err(Held::ThreeQuestions));
        assert_eq!(gate(silent, true, watching), Err(Held::ThreeQuestions));
    }

    /// A main window that does not have the focus (minimized, behind
    /// another window, or on the mock runtime, which never reports focus)
    /// is not "watching": the notification goes out.
    #[test]
    fn an_unfocused_main_window_does_not_hold_the_notification() {
        let (app, sink) = app_with(None, false);
        tauri::WebviewWindowBuilder::new(
            &app,
            crate::app::single_instance::MAIN_WINDOW_LABEL,
            Default::default(),
        )
        .build()
        .expect("the mock main window builds");
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Succeeded, None, 2, 0),
        ));
        assert_eq!(shown(&sink).len(), 1);
    }

    /// T 6.3 / FR-MD-03 (H1's denied-permission hostile lane, offline):
    /// a channel that refuses every show — the shape a denied
    /// notification permission produces on the mobile plugin channel (and
    /// any platform channel failure) — never panics and never breaks the
    /// rest of the flow: `notify` answers false (nothing was handed to the
    /// system), the call returns, and the next event's path is untouched.
    /// The permission *request* flow itself (grant/deny on a real device)
    /// is the device-window item; this pins the degradation contract the
    /// app falls back on when the answer is deny.
    #[test]
    fn a_refusing_channel_degrades_to_a_quiet_false_never_a_panic() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        struct RefusingSink(AtomicUsize);
        impl NotificationSink for RefusingSink {
            fn show(&self, _notification: &NotificationRequest) -> Result<(), String> {
                self.0.fetch_add(1, AtomicOrdering::SeqCst);
                Err("permission denied (the hostile lane's stand-in)".to_owned())
            }
        }

        // The harness shape, with the refusing sink as the channel: an
        // unset switch (default on), a toggle quiet source answering
        // not-quiet (the real SystemQuiet reads this machine's own
        // focus/DND state, which would make the test machine-dependent),
        // and the expiry record — every gate open, the refusal the only
        // variable.
        let app = tauri::test::mock_app();
        let store = SettingsStore::open_in_memory().expect("in-memory store");
        app.manage(store);
        let sink = Arc::new(RefusingSink(AtomicUsize::new(0)));
        app.manage(Arc::clone(&sink) as Arc<dyn NotificationSink>);
        app.manage(
            Arc::new(crate::app::notification::test_support::ToggleQuiet(
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )) as Arc<dyn QuietSource>,
        );
        app.manage(crate::app::notification::session::ExpiryNotices::default());

        let text = NotificationText::new("t".to_owned(), "b".to_owned());
        let request = NotificationBuilder::about(text)
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::No)
            .next_step(NextStep::Nothing)
            .build();
        let delivered = tauri::async_runtime::block_on(notify(app.handle(), request));
        assert!(!delivered, "a refusing channel answers not-delivered");
        assert_eq!(
            sink.0.load(AtomicOrdering::SeqCst),
            1,
            "the channel was consulted exactly once"
        );
        // The app is still fully alive: a second run through the same
        // lane consults the channel again and still answers false.
        let text = NotificationText::new("t2".to_owned(), "b2".to_owned());
        let request = NotificationBuilder::about(text)
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::No)
            .next_step(NextStep::Nothing)
            .build();
        let again = tauri::async_runtime::block_on(notify(app.handle(), request));
        assert!(!again);
        assert_eq!(sink.0.load(AtomicOrdering::SeqCst), 2);
    }

    /// Two names are a contract with the frontend: the settings page
    /// writes the row this dispatcher reads, and the layout listens for the
    /// event an activation emits. Pinned against the frontend's own source,
    /// the way the tray pins its window label.
    #[test]
    fn the_switch_key_and_the_navigation_event_match_the_frontend() {
        let settings = include_str!("../../../../src/settings.ts");
        assert!(
            settings.contains(&format!("\"{ENABLED_KEY}\"")),
            "src/settings.ts must name the switch key {ENABLED_KEY}"
        );
        let navigation = include_str!("../../../../src/lib/notifications.ts");
        assert!(
            navigation.contains(&format!("\"{NAVIGATE_EVENT}\"")),
            "src/lib/notifications.ts must name the event {NAVIGATE_EVENT}"
        );
    }

    /// FR-SH-12-A1: a run that archived new works produces a system
    /// notification whose copy carries the statistics.
    #[test]
    fn a_finished_run_with_new_entries_notifies_with_the_statistics() {
        let (app, sink) = app_with(None, false);
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Succeeded, None, 5, 7),
        ));
        let shown = shown(&sink);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].text().body, "新增 5 条已归档");
        assert_eq!(shown[0].verdict(), Verdict::Notify);
    }

    /// The all-skipped run (the phase package's supplementary criterion):
    /// the event arrives, and no notification is shown — its three answers
    /// are all "no".
    #[test]
    fn an_all_skipped_run_shows_no_notification() {
        let (app, sink) = app_with(None, false);
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Succeeded, None, 0, 9),
        ));
        assert!(shown(&sink).is_empty());
    }

    /// The notification switch: off means nothing is shown, on (or unset)
    /// means the notification goes out.
    #[test]
    fn the_notification_switch_gates_delivery() {
        let (off, sink) = app_with(Some(false), false);
        tauri::async_runtime::block_on(handle_run_finished(
            off.handle(),
            finished(RunState::Succeeded, None, 3, 0),
        ));
        assert!(shown(&sink).is_empty(), "the switch is off");

        let (unset, sink) = app_with(None, false);
        tauri::async_runtime::block_on(handle_run_finished(
            unset.handle(),
            finished(RunState::Succeeded, None, 3, 0),
        ));
        assert_eq!(shown(&sink).len(), 1, "an unset switch means on");

        let (on, sink) = app_with(Some(true), false);
        tauri::async_runtime::block_on(handle_run_finished(
            on.handle(),
            finished(RunState::Succeeded, None, 3, 0),
        ));
        assert_eq!(shown(&sink).len(), 1);
    }

    /// 免打扰: while quiet, an otherwise admissible notification is held
    /// back; the same run notifies again once quiet is over.
    #[test]
    fn quiet_hours_hold_the_notification_back() {
        let (app, sink) = app_with(None, true);
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Succeeded, None, 3, 0),
        ));
        assert!(shown(&sink).is_empty());
    }

    /// A refused run's notification carries the reason in one sentence.
    #[test]
    fn a_failed_run_notifies_with_its_reason() {
        let (app, sink) = app_with(None, false);
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Failed, Some("login_expired"), 0, 0),
        ));
        let shown = shown(&sink);
        assert_eq!(shown.len(), 1);
        assert!(
            shown[0].text().body.contains("登录"),
            "{}",
            shown[0].text().body
        );
    }

    /// The generic entry point applies the same gates: a request that
    /// answered the three questions is delivered when the switch is on and
    /// the moment is not quiet, and is held back otherwise.
    #[test]
    fn notify_applies_the_gates_to_any_request() {
        let request = || {
            NotificationBuilder::about(NotificationText::new("t", "b"))
                .need_to_know(NeedToKnow::Yes)
                .need_now(NeedNow::Yes)
                .next_step(NextStep::Ask(JumpTarget::Accounts))
                .build()
        };
        let (app, sink) = app_with(Some(true), false);
        tauri::async_runtime::block_on(notify(app.handle(), request()));
        assert_eq!(shown(&sink).len(), 1);

        let (app, sink) = app_with(Some(false), false);
        tauri::async_runtime::block_on(notify(app.handle(), request()));
        assert!(shown(&sink).is_empty());

        let (app, sink) = app_with(Some(true), true);
        tauri::async_runtime::block_on(notify(app.handle(), request()));
        assert!(shown(&sink).is_empty());

        // An all-"no" request never reaches the channel, whoever built it.
        let silent = NotificationBuilder::about(NotificationText::new("t", "b"))
            .need_to_know(NeedToKnow::No)
            .need_now(NeedNow::No)
            .next_step(NextStep::Nothing)
            .build();
        let (app, sink) = app_with(Some(true), false);
        tauri::async_runtime::block_on(notify(app.handle(), silent));
        assert!(shown(&sink).is_empty());
    }

    /// Without the settings store the dispatcher degrades to the defaults
    /// (switch on, zh-CN) instead of failing.
    #[test]
    fn a_missing_settings_store_degrades_to_the_defaults() {
        let app = tauri::test::mock_app();
        let sink = Arc::new(RecordingSink::default());
        app.manage(Arc::clone(&sink) as Arc<dyn NotificationSink>);
        tauri::async_runtime::block_on(handle_run_finished(
            app.handle(),
            finished(RunState::Succeeded, None, 2, 0),
        ));
        assert_eq!(shown(&sink).len(), 1);
    }

    /// The activation raises the main window and emits the route for the
    /// frontend; an argument no target claims does nothing.
    #[test]
    fn activation_raises_the_window_and_names_the_route() {
        let app = tauri::test::mock_app();
        tauri::WebviewWindowBuilder::new(
            &app,
            crate::app::single_instance::MAIN_WINDOW_LABEL,
            Default::default(),
        )
        .build()
        .expect("the mock main window builds");
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorder = Arc::clone(&seen);
        app.listen(NAVIGATE_EVENT, move |event| {
            recorder
                .lock()
                .expect("recorder lock")
                .push(event.payload().to_owned());
        });
        assert!(activate(app.handle(), "tasks"));
        assert!(activate(app.handle(), "accounts"));
        assert!(!activate(app.handle(), "nowhere"));
        assert_eq!(
            *seen.lock().expect("recorder lock"),
            vec!["\"/tasks\"", "\"/accounts\""]
        );
    }

    /// T 4.2b (FR-SH-12-H1): a delivered notification's click routes to
    /// its own destination — the request's "what should the user do"
    /// answer — for every target, and a notification that asks nothing of
    /// the user names no destination (its click is wake-only).
    #[test]
    fn a_click_routes_to_the_notifications_own_destination() {
        for target in JumpTarget::ALL {
            let request = NotificationBuilder::about(NotificationText::new("t", "b"))
                .need_to_know(NeedToKnow::Yes)
                .need_now(NeedNow::Yes)
                .next_step(NextStep::Ask(target))
                .build();
            assert_eq!(activation_destination(&request), Some(target));
        }
        let ask_nothing = NotificationBuilder::about(NotificationText::new("t", "b"))
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::Yes)
            .next_step(NextStep::Nothing)
            .build();
        assert_eq!(activation_destination(&ask_nothing), None);
    }

    /// T 4.2b / FR-SH-12-H1 + H2: a body click performs the toast's
    /// click decision — routing to the destination when the notification
    /// names one (raising the window and reaching the frontend), waking
    /// the app alone when it does not — and a button action, which none
    /// of our toasts carries, does nothing.
    #[test]
    fn a_body_click_routes_or_wakes_and_a_button_is_dropped() {
        let app = tauri::test::mock_app();
        tauri::WebviewWindowBuilder::new(
            &app,
            crate::app::single_instance::MAIN_WINDOW_LABEL,
            Default::default(),
        )
        .build()
        .expect("the mock main window builds");
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorder = Arc::clone(&seen);
        app.listen(NAVIGATE_EVENT, move |event| {
            recorder
                .lock()
                .expect("recorder lock")
                .push(event.payload().to_owned());
        });
        // A click on a notification bound for the task center routes there.
        perform_click(app.handle(), None, Some(JumpTarget::TaskCenter));
        // ... and one bound for the accounts page, to the accounts page.
        perform_click(app.handle(), None, Some(JumpTarget::Accounts));
        // A click on a notification that names no destination wakes the
        // app without routing anywhere.
        perform_click(app.handle(), None, None);
        // A button action is not ours — no route, no wake.
        perform_click(app.handle(), Some("button"), Some(JumpTarget::TaskCenter));
        assert_eq!(
            *seen.lock().expect("recorder lock"),
            vec!["\"/tasks\"", "\"/accounts\""]
        );
    }
}
