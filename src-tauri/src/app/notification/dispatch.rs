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
//! notification (tauri-plugin-notification) in the app, a recorder in the
//! tests. [`notify`] is the Shell-wide entry point — any module that
//! answered the three questions for a notification calls it; the run
//! outcomes go through [`handle_run_finished`], a sign-in expiry through
//! [`super::session::handle_session_expired`].

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::core::acquisition::RunFinished;
use crate::storage::settings::SettingsStore;

use super::policy::{self, Notice};
use super::questions::{NotificationBuilder, NotificationRequest, Verdict};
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

/// The platform channel: tauri-plugin-notification's system notification.
///
/// A plain toast at standard priority — never a break-through (alarm,
/// reminder, critical): the system's own do-not-disturb governs it.
pub(crate) struct SystemSink(pub(crate) tauri::AppHandle<tauri::Wry>);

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
pub trait ActivationSource: Send + Sync + 'static {
    /// Registers the handler the platform calls with an activation argument.
    fn watch(&self, activate: std::sync::Arc<dyn Fn(&str) + Send + Sync>);
}

/// T 4.2's activation source: none.
///
/// tauri-plugin-notification 2.4's desktop channel sends notifications and
/// reports nothing back — it exposes no click callback and no activation
/// argument (its `show` posts the toast and returns). So the app cannot
/// learn which notification the user clicked; a click only lets the system
/// raise the app. [`activate`] is wired and tested for the source a later
/// decision plugs in here (see the delivery report's decision item on
/// FR-SH-12-H1).
pub(crate) struct UnreportedActivations;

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
    /// (absent means not quiet) and the main window's focus.
    async fn now<R: Runtime>(app: &AppHandle<R>) -> Self {
        Self {
            quiet: is_quiet(app),
            watching: main_window_focused(app).await,
        }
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
    if let Err(error) = crate::app::single_instance::focus_main_window(app) {
        tracing::warn!(error = %error, "the notification activation could not raise the main window");
    }
    if let Err(error) = app.emit(NAVIGATE_EVENT, target.route()) {
        tracing::warn!(error = %error, "the notification activation could not reach the frontend");
    }
    tracing::info!(target = target.route(), "notification activated");
    true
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
}
