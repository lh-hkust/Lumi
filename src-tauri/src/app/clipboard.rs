//! Clipboard listening and the tray's paste-collect lane (T 4.1 /
//! FR-SH-03, IA §4).
//!
//! Two lanes share one decision chain — the J1 同入口 rule made concrete
//! at the boundary where text arrives without the smart bar:
//!
//! * the **listener** — a Rust-side watcher that observes the clipboard
//!   while the switch ([`LISTEN_ENABLED_KEY`]) is on, so a link copied
//!   anywhere (the WebView hidden to the tray, minimized, or simply
//!   unfocused) still silently creates a collecting job;
//! * the **tray's「粘贴并收藏」** — the menu item reads the clipboard on
//!   click and silently creates, raising no window (全程不抢焦点).
//!
//! Both lanes hand their text to the same [`collect_text`]: the plan
//! guard, the engine's own recognition ([`WorkEngine::parse_link`] — the
//! registry parse the smart bar's preview and the J2 create already
//! run), then the **existing creation commands** (`ui::acquisition::
//! start_single_work` for a single work, `create_list_task` for an
//! author/variant listing — the same commands the renderer calls, so
//! every gate that lands on them lands here too; no new creation
//! channel), and the run pipeline's own incremental dedup (INV-LIB-01)
//! handles a repeated link — the lanes keep no dedup of their own
//! beyond change detection.
//!
//! ## The two silences, and the one notification
//!
//! A clipboard the engine's recognition refuses is **silence** for the
//! listener — FR-SH-03-H1 and the phase supplement (非链接内容零动作零
//! 通知): the user copied something in another app and asked for
//! nothing, so the listener never disturbs. The tray lane is different:
//! the user *clicked* 粘贴并收藏, so a refusal is something they need
//! to know now (the notification three questions: yes / yes / nothing —
//! no page was created, so there is nowhere to jump). That one
//! notification goes through the Shell's single door —
//! [`notification::dispatch::notify`] with the three questions answered
//! through the builder — and only for a *link-shaped* refusal
//! ([`looks_like_link`]): a clipboard that never looked like a link
//! (plain text, an image, an empty read) is the other silence, for both
//! lanes.
//!
//! ## The mobile clipboard ruling (T 6.3 / FR-MD-03 — pinned compliance)
//!
//! Android 10+ restricts background clipboard **reads**: an app without
//! focus (backgrounded, or another app in the foreground) cannot read
//! the clipboard at all — the OS answers nothing, not stale data. That
//! platform rule makes this module's existing semantics the compliant
//! shape with **zero mobile changes** (the ruling 确认并钉住):
//!
//! * the *listener* only ever reads meaningfully while the app is in
//!   the foreground (the no-fight rule below holds it while the window
//!   is focused; an Android backgrounded read answers nothing
//!   anyway), so the silent-watcher lane degrades to a no-op behind
//!   the OS's own gate, never an error surface;
//! * the *tray's* paste-collect lane does not exist on a mobile shell
//!   (no tray — the capability declaration crops it, FR-MD-03-A2),
//!   and the user-facing paste lane is the smart bar's own foreground
//!   paste (the J1 entry), which reads the clipboard exactly when the
//!   app has focus — the foreground-read semantics the restriction
//!   demands.
//!
//! No mobile branch exists in this module (D1's red line): the OS's
//! restriction is the gate, the code's shape already passes through
//! it.
//!
//! ## The listener does not fight the smart bar (IA-02)
//!
//! The listener never acts while the main window holds the keyboard
//! focus — that is the moment the user is pasting *into* the app (the
//! global Ctrl+V and the smart bar's own paste lane own it), and the
//! moment the user is copying *inside* the app (re-sharing a link from
//! a task row must not re-collect it). The focus fact is the same one
//! FB-05 uses for notifications
//! ([`dispatch::main_window_focused`](crate::app::notification::dispatch)).
//! The listener still *tracks* the text it sees while focused, so a
//! paste into the app is never collected retroactively once the window
//! loses focus.
//!
//! ## Cost (极低资源消耗)
//!
//! ASSUMPTION (T 4.1): tauri-plugin-clipboard-manager's desktop API is
//! read/write only — it provides no clipboard-change event — so the
//! listener watches by comparison on a 500 ms interval (the N1
//! scenario's "识别 ≤1s" budget: worst-case detection plus a pure
//! recognition stays under it). The per-tick work while nothing changed
//! is one settings point-read, one focus query, one clipboard text read
//! and a string compare — microseconds; while the switch is off the
//! tick reads the switch and touches nothing else (the clipboard
//! included). No busy spin, and no platform-specific event plumbing, so
//! the lane stays portable and testable.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave the tray's paste lane (paste_and_collect / read_clipboard_text / the TrayPaste route): the desktop tray menu is its only caller; a mobile shell has no tray, and its smart-bar paste is the frontend's own lane (the Android-10+ compliance note above).
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::sync::Arc;

use tauri::{AppHandle, Manager, Runtime};

use crate::app::notification::dispatch;
use crate::app::notification::questions::{NeedNow, NeedToKnow, NextStep, NotificationBuilder};
use crate::app::notification::texts;
use crate::core::acquisition::{PipelineError, RunId, WorkEngine};
use crate::platform::contract::{ParsedTarget, TargetKind};
use crate::storage::settings::SettingsStore;

/// Settings key holding whether clipboard listening is on (`"1"`/`"0"`).
///
/// ASSUMPTION (T 4.1): FR-SH-03 names the switch but not its default.
/// The N1 scenario's given is 开启监听, and the notification switch's own
/// precedent (FR-SH-12 通知开关默认开启) points the same way, so an unset
/// row means **on** — a fresh install gets the behavior the feature
/// exists for, and the user turns it off from the settings page.
pub const LISTEN_ENABLED_KEY: &str = "clipboard.listen_enabled";

/// How often the listener looks at the clipboard (the module docs'
/// cost note holds the reasoning).
const LISTEN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// The longest clipboard text the lanes will consider as a link
/// candidate; anything longer (a copied document) is skipped without a
/// parse. Generous against real URLs — a douyin share link is a few
/// dozen bytes — and cheap against the engine's whole-text scan.
const LINK_TEXT_LIMIT: usize = 2048;

/// Which lane a clipboard text arrived through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardEntry {
    /// The tray menu's「粘贴并收藏」(IA §4): a click the user made, so a
    /// refusal is worth one notification.
    TrayPaste,
    /// The background listener: the user asked for nothing, so every
    /// refusal is silence (FR-SH-03-H1).
    Listener,
}

/// Whether one clipboard text is link-shaped — the tray lane's line
/// between the refusal notification and the other silence.
///
/// A shape check, not platform recognition: an explicit scheme marker
/// (`://`, any case) anywhere in the text (share text wraps links in
/// prose — the platform parse scans it out), within
/// [`LINK_TEXT_LIMIT`] bytes. Plain text, an image, and a scheme-less
/// host the platform layer does not claim all read as non-links: the
/// parse still ran and refused them, so nothing is collected either
/// way — this check only decides whether the tray lane *explains* the
/// refusal.
fn looks_like_link(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.len() <= LINK_TEXT_LIMIT
        && trimmed.to_ascii_lowercase().contains("://")
}

/// What the plan guard does with one clipboard text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClipboardPlan {
    /// No link candidate — no text, whitespace, or an oversized read.
    /// Both lanes take no action and send nothing.
    Skip,
    /// A candidate — the engine's own recognition decides (the parse
    /// scans share text and refuses everything it does not know).
    Recognize(String),
}

/// The plan guard: trims the text and bounds it before any parse.
fn plan(text: Option<&str>) -> ClipboardPlan {
    let trimmed = match text.map(str::trim) {
        Some(trimmed) => trimmed,
        None => return ClipboardPlan::Skip,
    };
    if trimmed.is_empty() || trimmed.len() > LINK_TEXT_LIMIT {
        return ClipboardPlan::Skip;
    }
    ClipboardPlan::Recognize(trimmed.to_owned())
}

/// Which creation command a recognized link belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardRoute {
    /// A single-work link — the J1 command.
    SingleWork,
    /// An author/variant listing link — the J2 command, with the
    /// parse's own kind (a homepage parses to `author_posts`; the J2
    /// tab choice has no user here, so the posts semantics stand).
    Listing(TargetKind),
}

/// Maps a parsed target to its creation command — pure, so the routing
/// table is testable without an engine.
fn route_parsed(target: &ParsedTarget) -> ClipboardRoute {
    if target.kind == TargetKind::SingleWork {
        ClipboardRoute::SingleWork
    } else {
        ClipboardRoute::Listing(target.kind)
    }
}

/// What one collect did — the lanes' log record and the tests' answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClipboardOutcome {
    /// No action, no notification (an empty or oversized clipboard; a
    /// plain-text clipboard; the listener's refusals).
    Skipped,
    /// A single-work run was created through the J1 command.
    SingleWorkCreated {
        /// The created run (the task center's row).
        run_id: RunId,
    },
    /// A listing task and its first run were created through the J2
    /// command.
    ListingCreated {
        /// The created task's row id.
        task_id: crate::core::acquisition::TaskId,
        /// The first run (queued and executing).
        run_id: RunId,
    },
    /// A link-shaped text the recognition refused. The tray lane asked
    /// for one notification; `notified` says whether the gates handed
    /// it to the system. The listener never asks.
    Unrecognized { notified: bool },
    /// The link was recognized but the creation command refused it —
    /// the engine's own refusal (for one example: the global defaults
    /// with every content switch off answer `no_content_selected`).
    /// Nothing was created; the refusal is logged, never notified —
    /// the run pipeline owns user-facing failure reporting, and a
    /// refused creation leaves no run to report on.
    CreationRefused { code: String },
}

/// Runs the shared decision chain over one clipboard text — the seam
/// the tests drive (the clipboard *read* is the only part not here).
///
/// The plan guard, the engine's recognition, the creation commands,
/// and the one notification: see the module docs. The answer is the
/// outcome record the lanes log.
async fn collect_text<R: Runtime>(
    app: &AppHandle<R>,
    entry: ClipboardEntry,
    text: Option<String>,
) -> ClipboardOutcome {
    let ClipboardPlan::Recognize(url) = plan(text.as_deref()) else {
        tracing::debug!(?entry, "the clipboard holds no link candidate");
        return ClipboardOutcome::Skipped;
    };
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let route = match engine.parse_link(&url).await {
        Ok(target) => route_parsed(&target),
        Err(error) => return refused(app, entry, &url, error).await,
    };
    create(app, entry, &url, route).await
}

/// Handles a recognition refusal: the two silences and the tray lane's
/// one notification.
async fn refused<R: Runtime>(
    app: &AppHandle<R>,
    entry: ClipboardEntry,
    url: &str,
    error: PipelineError,
) -> ClipboardOutcome {
    if entry == ClipboardEntry::Listener || !looks_like_link(url) {
        // The listener never explains a refusal (FR-SH-03-H1, 零打扰);
        // a non-link clipboard is silence for both lanes (the phase
        // supplement: 非链接内容零动作零通知).
        //
        // The log carries the stable code only, never the error's
        // Display: an `UnsupportedLink` echoes the whole clipboard text
        // back (the registry fills the refused input into the error),
        // and the clipboard is the machine's credential-densest channel
        // — raw copied text never rides the logs (the redact layer only
        // catches key/value shapes, not bare values).
        tracing::debug!(
            ?entry,
            code = error.code(),
            "the clipboard held no supported link; nothing was collected and nothing was sent"
        );
        return ClipboardOutcome::Skipped;
    }
    // The tray lane: the user clicked 收藏 and nothing was collected —
    // they need to know, and now. The three questions' third answer is
    // "nothing": no page was created, so there is nowhere to jump.
    let language = dispatch::ui_language(app).await;
    let request = match texts::clipboard_unrecognized(language.as_deref()) {
        Ok(text) => NotificationBuilder::about(text)
            .need_to_know(NeedToKnow::Yes)
            .need_now(NeedNow::Yes)
            .next_step(NextStep::Nothing)
            .build(),
        Err(error) => {
            tracing::warn!(
                error,
                "the clipboard notification could not be worded; nothing is shown"
            );
            return ClipboardOutcome::Unrecognized { notified: false };
        }
    };
    let notified = dispatch::notify(app, request).await;
    // The code only, for the same reason as the refusal above: the
    // error's Display would put the clipboard text into an INFO record.
    tracing::info!(
        notified,
        code = error.code(),
        "the tray paste-collect click found no supported link; one notification was asked for"
    );
    ClipboardOutcome::Unrecognized { notified }
}

/// Creates through the existing commands — the J1 command for a single
/// work, the J2 command for a listing (the same functions the renderer
/// calls, gates included).
async fn create<R: Runtime>(
    app: &AppHandle<R>,
    entry: ClipboardEntry,
    url: &str,
    route: ClipboardRoute,
) -> ClipboardOutcome {
    let created = match route {
        ClipboardRoute::SingleWork => {
            crate::ui::acquisition::start_single_work(app.clone(), url.to_owned(), None, None)
                .await
                .map(|run_id| ClipboardOutcome::SingleWorkCreated { run_id })
        }
        ClipboardRoute::Listing(kind) => crate::ui::acquisition::create_list_task(
            app.clone(),
            url.to_owned(),
            kind.code().to_owned(),
            None,
            None,
        )
        .await
        .map(|start| ClipboardOutcome::ListingCreated {
            task_id: start.task_id,
            run_id: start.run_id,
        }),
    };
    match created {
        Ok(outcome) => {
            tracing::info!(
                ?entry,
                ?outcome,
                source = url,
                "a clipboard collect was created"
            );
            outcome
        }
        Err(error) => {
            // The engine refused the creation itself — logged, never
            // notified (see ClipboardOutcome::CreationRefused). The
            // record carries the stable code the task rows and the
            // locale keys share, never the error's Debug/Display (the
            // message half may carry the refused input's text).
            tracing::warn!(
                ?entry,
                code = %error.code,
                source = url,
                "the clipboard collect was recognized but the creation was refused"
            );
            ClipboardOutcome::CreationRefused { code: error.code }
        }
    }
}

/// Reads the clipboard's text through the plugin's Rust-side state
/// (the accessor `ClipboardExt::clipboard` reads, taken without the
/// panic path — a wiring fault must degrade, not crash the lane).
///
/// `None` for a clipboard without text (an image, a file list), a read
/// that failed (the clipboard locked by its owner), a missing plugin
/// state, or a task that did not join — every one of them is "no link
/// candidate" to the caller. The plugin's own desktop warning forbids
/// the main thread (a Linux deadlock), and the read is OS I/O, so it
/// runs on the blocking pool.
async fn read_clipboard_text<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let clipboard = app.try_state::<tauri_plugin_clipboard_manager::Clipboard<R>>()?;
        clipboard.read_text().ok()
    })
    .await
    .ok()
    .flatten()
}

/// The tray menu's「粘贴并收藏」lane (IA §4): read the clipboard, run the
/// shared chain, raise no window — a successful collect is silent (the
/// task center carries the run, and the run pipeline's own
/// notifications speak for its outcome).
///
/// The menu event handler runs on the main thread, so the whole lane
/// moves onto the async runtime before anything is touched.
pub(crate) fn paste_and_collect<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let text = read_clipboard_text(&app).await;
        let outcome = collect_text(&app, ClipboardEntry::TrayPaste, text).await;
        tracing::debug!(?outcome, "the tray paste-collect lane finished");
    });
}

// ---------------------------------------------------------------------------
// The listener
// ---------------------------------------------------------------------------

/// The listener's baseline bookkeeping.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ListenerPhase {
    /// No baseline: listening is off, or the first tick after it turned
    /// on (or after startup). The next read becomes the baseline and
    /// collects nothing — content that predates the session, or the
    /// toggle, is never grabbed by surprise.
    Establishing,
    /// Watching: `last` is the clipboard text the previous tick saw.
    Tracking { last: Option<String> },
}

/// What one tick does with its facts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TickAction {
    /// Nothing: off, the baseline, or an unchanged clipboard.
    Nothing,
    /// The text changed while the main window holds the focus: the
    /// paste lane owns the moment (IA-02) — track it, collect nothing.
    TrackedPastFocused,
    /// The text changed and the window does not hold the focus: hand it
    /// to the collect lane (`None` too — a cleared clipboard is a
    /// change, answered by the plan guard's skip).
    Collect(Option<String>),
}

/// One tick's decision — pure over the phase and the tick's three
/// facts (the switch, the focus, the clipboard text), so the listening
/// rules are table-testable without a clock or a clipboard.
fn tick(
    phase: ListenerPhase,
    enabled: bool,
    focused: bool,
    text: Option<String>,
) -> (ListenerPhase, TickAction) {
    if !enabled {
        // Off: no tracking, and the next on needs a fresh baseline.
        return (ListenerPhase::Establishing, TickAction::Nothing);
    }
    match phase {
        ListenerPhase::Establishing => (
            ListenerPhase::Tracking { last: text.clone() },
            TickAction::Nothing,
        ),
        ListenerPhase::Tracking { last } => {
            if text == last {
                return (ListenerPhase::Tracking { last }, TickAction::Nothing);
            }
            let next = ListenerPhase::Tracking { last: text.clone() };
            if focused {
                (next, TickAction::TrackedPastFocused)
            } else {
                (next, TickAction::Collect(text))
            }
        }
    }
}

/// One tick's facts — the switch, the focus, and the clipboard text,
/// read together on the blocking pool (one task per tick, three cheap
/// calls; the module docs' cost note).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TickFacts {
    /// The `clipboard.listen_enabled` switch in effect.
    enabled: bool,
    /// Whether the main window holds the keyboard focus (FB-05's fact).
    focused: bool,
    /// The clipboard text; `None` when the clipboard holds none.
    text: Option<String>,
}

/// Reads one tick's facts. The switch is read first and nothing else
/// is touched while it is off (关闭监听 means the listener stops
/// observing, not that it keeps looking and does nothing). A degraded
/// read keeps the documented default — the switch on, because a broken
/// read must not take the lane down — and is logged, never silent.
async fn read_tick<R: Runtime>(app: &AppHandle<R>) -> Result<TickFacts, String> {
    let app = app.clone();
    let window = app.get_webview_window(crate::app::single_instance::MAIN_WINDOW_LABEL);
    tauri::async_runtime::spawn_blocking(move || {
        let enabled = match app.try_state::<SettingsStore>() {
            Some(store) => match store.get_bool(LISTEN_ENABLED_KEY) {
                Ok(stored) => stored.unwrap_or(true),
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "the clipboard-listen switch could not be read; the default (on) stands"
                    );
                    true
                }
            },
            None => {
                tracing::warn!(
                    "the settings store is unavailable; the clipboard listener defaults to on"
                );
                true
            }
        };
        if !enabled {
            return TickFacts {
                enabled,
                focused: false,
                text: None,
            };
        }
        let focused = match &window {
            Some(window) => window.is_focused().unwrap_or(false),
            None => false,
        };
        let text = app
            .try_state::<tauri_plugin_clipboard_manager::Clipboard<R>>()
            .and_then(|clipboard| clipboard.read_text().ok());
        TickFacts {
            enabled,
            focused,
            text,
        }
    })
    .await
    .map_err(|error| format!("the clipboard tick could not be read: {error}"))
}

/// The listener's loop — thin wiring over the pure [`tick`]: read the
/// tick's facts, apply the decision, run the one action. The loop is
/// the only part with a clock and a clipboard; every rule in it is
/// table-tested in [`tick`] and the collect chain in [`collect_text`].
async fn listener_loop<R: Runtime>(app: AppHandle<R>) {
    let mut phase = ListenerPhase::Establishing;
    let mut ticker = tokio::time::interval(LISTEN_INTERVAL);
    // A delayed tick (a busy runtime) fires once on the next wake,
    // never as a burst of catch-up reads.
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tracing::info!(
        interval_ms = LISTEN_INTERVAL.as_millis() as u64,
        "the clipboard listener is watching"
    );
    loop {
        ticker.tick().await;
        let Ok(facts) = read_tick(&app).await else {
            continue;
        };
        let (next, action) = tick(phase, facts.enabled, facts.focused, facts.text);
        phase = next;
        match action {
            TickAction::Nothing => {}
            TickAction::TrackedPastFocused => {
                tracing::debug!(
                    "the clipboard changed while the main window holds the focus; the paste lane owns it"
                );
            }
            TickAction::Collect(text) => {
                let outcome = collect_text(&app, ClipboardEntry::Listener, text).await;
                tracing::info!(?outcome, "the clipboard listener handled a change");
            }
        }
    }
}

/// Starts the listener (the app wiring's step, once per process, once
/// the settings store and the engine exist).
pub(crate) fn start_listener<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(listener_loop(app));
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::notification::dispatch::NotificationSink;
    use crate::app::notification::questions::Verdict;
    use crate::app::notification::test_support::{shown, RecordingSink};
    use crate::core::acquisition::options::setting_keys;
    use crate::core::acquisition::{SettingsOptionsSource, TaskModelStore};
    use crate::platform::contract::{
        AdapterError, AuthorId, PageBatch, PageCursor, PlatformId, TargetRef, WorkId, WorkMeta,
    };
    use crate::platform::AdapterRegistry;
    use crate::storage::database::Database;
    use crate::storage::download::StreamingDownloader;
    use crate::storage::library::LibraryStore;

    // ------------------------------------------------------------------
    // The pure tables (the plan guard, the link shape, the tick)
    // ------------------------------------------------------------------

    /// FR-SH-03-H1's line and the tray lane's line: what counts as
    /// link-shaped, and what does not.
    #[test]
    fn the_link_shape_table() {
        for text in [
            "https://v.douyin.com/abc123/",
            "http://www.douyin.com/video/1",
            // Share text wraps the link in prose — the marker scan
            // sees it wherever it sits.
            "7.32 FYI:/ share text around https://v.douyin.com/abc/ see it",
            "HTTPS://V.DOUYIN.COM/ABC/",
            "看看这个：https://example.com/watch?v=1",
        ] {
            assert!(looks_like_link(text), "{text}");
        }
        for text in [
            "",
            "   ",
            "你好，这是一段普通文本",
            // A scheme-less host the platform layer does not claim
            // reads as non-link here (a scheme-less douyin short host
            // is recognized by the parse itself).
            "v.douyin.com/abc/",
            "看看这个 v.douyin.com/abc",
            "a\nb\nc",
        ] {
            assert!(!looks_like_link(text), "{text}");
        }
        // The length bound: a candidate at the limit passes, one past
        // it does not.
        let at = format!(
            "https://x/{}",
            "a".repeat(LINK_TEXT_LIMIT - "https://x/".len())
        );
        assert_eq!(at.len(), LINK_TEXT_LIMIT);
        assert!(looks_like_link(&at));
        let over = format!(
            "https://x/{}",
            "a".repeat(LINK_TEXT_LIMIT + 1 - "https://x/".len())
        );
        assert!(!looks_like_link(&over));
    }

    /// The plan guard: no text, whitespace, or an oversized read is
    /// skipped; a candidate is trimmed and recognized.
    #[test]
    fn the_plan_table() {
        assert_eq!(plan(None), ClipboardPlan::Skip);
        assert_eq!(plan(Some("")), ClipboardPlan::Skip);
        assert_eq!(plan(Some("  \n ")), ClipboardPlan::Skip);
        let oversized = "a".repeat(LINK_TEXT_LIMIT + 1);
        assert_eq!(plan(Some(&oversized)), ClipboardPlan::Skip);
        assert_eq!(
            plan(Some("  https://v.douyin.com/a/  ")),
            ClipboardPlan::Recognize("https://v.douyin.com/a/".to_owned())
        );
    }

    /// The listener's tick matrix (FR-SH-03-N1/A1 and the no-fight rule
    /// against IA-02's Ctrl+V): off stops observing, the first on-tick
    /// is the baseline, an unchanged clipboard acts never, a change
    /// while focused is tracked but not collected, and a change while
    /// unfocused is collected.
    #[test]
    fn the_tick_table() {
        let text = |value: &str| Some(value.to_owned());

        // Off: nothing, from any phase — and the phase resets, so the
        // next on needs a fresh baseline (A1: a link copied while off
        // is never collected after the toggle).
        for phase in [
            ListenerPhase::Establishing,
            ListenerPhase::Tracking { last: text("a") },
        ] {
            assert_eq!(
                tick(phase, false, false, text("b")),
                (ListenerPhase::Establishing, TickAction::Nothing)
            );
        }

        // The first on-tick establishes the baseline and collects
        // nothing — content that predates the session or the toggle is
        // never grabbed by surprise.
        assert_eq!(
            tick(ListenerPhase::Establishing, true, false, text("a")),
            (
                ListenerPhase::Tracking { last: text("a") },
                TickAction::Nothing
            )
        );

        let tracking = ListenerPhase::Tracking { last: text("a") };

        // Unchanged: nothing, text or none.
        assert_eq!(
            tick(tracking.clone(), true, false, text("a")),
            (tracking.clone(), TickAction::Nothing)
        );

        // Changed while focused: tracked, not collected (the paste lane
        // owns the moment) — and never collected retroactively once
        // the focus is lost.
        let (phase, action) = tick(tracking.clone(), true, true, text("b"));
        assert_eq!(action, TickAction::TrackedPastFocused);
        assert_eq!(
            tick(phase, true, false, text("b")),
            (
                ListenerPhase::Tracking { last: text("b") },
                TickAction::Nothing
            )
        );

        // Changed while unfocused: collected.
        assert_eq!(
            tick(tracking, true, false, text("b")),
            (
                ListenerPhase::Tracking { last: text("b") },
                TickAction::Collect(text("b"))
            )
        );
    }

    /// A contract with the frontend, pinned against its own source the
    /// way the notification switch's key is: the settings page writes
    /// the row this listener reads.
    #[test]
    fn the_switch_key_matches_the_frontend() {
        let settings = include_str!("../../../src/settings.ts");
        assert!(
            settings.contains(&format!("\"{LISTEN_ENABLED_KEY}\"")),
            "src/settings.ts must name the clipboard-listen key {LISTEN_ENABLED_KEY}"
        );
    }

    // ------------------------------------------------------------------
    // The decision matrix (command-function direct calls over a real
    // engine, offline — the phase's test strategy)
    // ------------------------------------------------------------------

    /// The clipboard tests' stand-in platform: claims `clipboard://`
    /// links and parses them by shape (`work/…` a single work,
    /// `author/…` an author listing, anything else a refused link), so
    /// the matrix runs against the real engine offline. Every fetch
    /// refuses (paid content) so a spawned run fails instantly
    /// without touching the network — the matrix asserts creation,
    /// never execution.
    struct ClipboardAdapter {
        platform: PlatformId,
    }

    #[async_trait::async_trait]
    impl crate::platform::PlatformAdapter for ClipboardAdapter {
        fn platform(&self) -> PlatformId {
            self.platform
        }

        fn capabilities(&self) -> &crate::platform::CapabilityFlags {
            static CAPS: std::sync::OnceLock<crate::platform::CapabilityFlags> =
                std::sync::OnceLock::new();
            CAPS.get_or_init(|| crate::platform::CapabilityFlags {
                supports_single_work: true,
                ..Default::default()
            })
        }

        fn can_parse(&self, url: &str) -> bool {
            url.contains("clipboard://")
        }

        async fn parse_url(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
            // Scan the link out of share text the way the real parser
            // does (can_parse guarantees the marker is present).
            let start = input
                .find("clipboard://")
                .expect("can_parse gates the claim");
            let token = input[start..].split_whitespace().next().unwrap_or_default();
            let path = token.trim_start_matches("clipboard://");
            if let Some(work_id) = path.strip_prefix("work/") {
                return Ok(ParsedTarget {
                    platform: self.platform,
                    kind: TargetKind::SingleWork,
                    reference: TargetRef::Work {
                        work_id: WorkId::new(work_id),
                    },
                });
            }
            if let Some(author_id) = path.strip_prefix("author/") {
                return Ok(ParsedTarget {
                    platform: self.platform,
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new(author_id),
                    },
                });
            }
            Err(AdapterError::UnsupportedLink {
                url: token.to_owned(),
            })
        }

        async fn fetch_work_meta(
            &self,
            work_id: &WorkId,
            _session: Option<&crate::platform::AdapterSession>,
        ) -> Result<WorkMeta, AdapterError> {
            Err(AdapterError::PaidContent {
                platform: self.platform,
                work_id: work_id.clone(),
            })
        }

        async fn list_page(
            &self,
            _target: &crate::platform::contract::ListRequest,
            _cursor: Option<PageCursor>,
            _session: Option<&crate::platform::AdapterSession>,
        ) -> Result<PageBatch, AdapterError> {
            Err(AdapterError::UnsupportedLink {
                url: "clipboard://".to_owned(),
            })
        }
    }

    /// A mock app with everything the collect chain reads: the
    /// notification gates' settings store (switch unset means on) and
    /// channel recorder, and a real engine over the clipboard test
    /// platform.
    struct Harness {
        app: tauri::App<tauri::test::MockRuntime>,
        sink: Arc<RecordingSink>,
    }

    /// Builds the harness. `content_off` turns every content switch of
    /// the engine's global defaults off — the hostile no-content
    /// configuration the creation commands refuse.
    fn clipboard_harness(content_off: bool) -> Harness {
        let app = tauri::test::mock_app();
        // The notification gates' store: the switch is unset (on).
        app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
        let sink = Arc::new(RecordingSink::default());
        app.manage(Arc::clone(&sink) as Arc<dyn NotificationSink>);
        // The engine's options store, with the hostile variant's
        // switches written before the source wraps the store.
        let store = SettingsStore::open_in_memory().expect("in-memory options store");
        if content_off {
            for key in [
                setting_keys::VIDEO,
                setting_keys::COVER,
                setting_keys::MUSIC,
                setting_keys::AVATAR,
                setting_keys::METADATA_JSON,
            ] {
                store.set_bool(key, false).expect("the switch writes");
            }
        }
        let library_root = std::env::temp_dir().join(format!(
            "lumicatch-clipboard-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("the clock is past the epoch")
                .as_nanos()
        ));
        let library = Arc::new(
            LibraryStore::new(Database::open_in_memory().expect("db"), library_root)
                .expect("library"),
        );
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(ClipboardAdapter {
            platform: PlatformId::new("clipboard"),
        }));
        let downloader = StreamingDownloader::new(Default::default()).expect("downloader");
        app.manage(Arc::new(WorkEngine::new(
            Arc::new(registry),
            Arc::new(downloader),
            library,
            Arc::new(SettingsOptionsSource::new(store)),
            Arc::new(TaskModelStore::new(Database::open_in_memory().expect("db"))),
        )));
        Harness { app, sink }
    }

    /// The runs the engine's table holds, through the same command the
    /// task center reads.
    fn runs_of(harness: &Harness) -> Vec<crate::core::acquisition::WorkRunSnapshot> {
        crate::ui::acquisition::list_work_runs(harness.app.handle().clone())
    }

    /// One collect, driven directly at the seam.
    fn collect(harness: &Harness, entry: ClipboardEntry, text: Option<&str>) -> ClipboardOutcome {
        tauri::async_runtime::block_on(collect_text(
            harness.app.handle(),
            entry,
            text.map(str::to_owned),
        ))
    }

    /// N1 over the tray lane: a single-work link creates a run through
    /// the J1 command — silently, the notification channel left alone.
    #[test]
    fn a_single_work_link_creates_a_run() {
        let harness = clipboard_harness(false);
        for entry in [ClipboardEntry::TrayPaste, ClipboardEntry::Listener] {
            let url = format!("clipboard://work/w-{entry:?}");
            let outcome = collect(&harness, entry, Some(&url));
            let ClipboardOutcome::SingleWorkCreated { run_id } = outcome else {
                panic!("{entry:?}: {outcome:?}");
            };
            let runs = runs_of(&harness);
            assert!(
                runs.iter()
                    .any(|run| run.run_id == run_id && run.url == url),
                "{entry:?}: the created run is in the engine's table, got {runs:?}"
            );
        }
        assert!(
            shown(&harness.sink).is_empty(),
            "a created collect sends no notification"
        );
    }

    /// The listing route: an author link creates a task plus its first
    /// run through the J2 command.
    #[test]
    fn an_author_link_creates_a_listing_task() {
        let harness = clipboard_harness(false);
        let url = "clipboard://author/sec-1";
        let outcome = collect(&harness, ClipboardEntry::TrayPaste, Some(url));
        let ClipboardOutcome::ListingCreated { task_id, run_id } = outcome else {
            panic!("{outcome:?}");
        };
        // The task row (the intent) and the run row (the execution) both
        // exist — read through the engine's own table.
        let engine = Arc::clone(harness.app.state::<Arc<WorkEngine>>().inner());
        let runs = tauri::async_runtime::block_on(engine.task_runs_of(task_id))
            .expect("the task's runs read");
        assert!(
            runs.iter().any(|run| run.id == run_id),
            "the listing run belongs to the created task, got {runs:?}"
        );
        let all = runs_of(&harness);
        assert!(
            all.iter().any(|run| run.run_id == run_id && run.url == url),
            "the listing run is in the engine's table, got {all:?}"
        );
        assert!(shown(&harness.sink).is_empty());
    }

    /// FR-SH-03-H1 + the phase supplement (非链接内容零动作零通知):
    /// plain text is silence for both lanes — no run, no task, no
    /// notification.
    #[test]
    fn plain_text_is_silence_for_both_lanes() {
        for entry in [ClipboardEntry::TrayPaste, ClipboardEntry::Listener] {
            let harness = clipboard_harness(false);
            for text in ["", "   ", "你好，这是一段普通文本", "v.douyin.com/abc/"] {
                assert_eq!(
                    collect(&harness, entry, Some(text)),
                    ClipboardOutcome::Skipped,
                    "{entry:?}: {text:?}"
                );
            }
            assert_eq!(collect(&harness, entry, None), ClipboardOutcome::Skipped);
            assert!(runs_of(&harness).is_empty(), "{entry:?}: no run");
            assert!(
                shown(&harness.sink).is_empty(),
                "{entry:?}: no notification"
            );
        }
    }

    /// A link-shaped clipboard the recognition refuses: the tray lane
    /// explains it with one notification through the gates (three
    /// questions answered, the copy pinned); the listener stays
    /// silent; a notification switch turned off holds it back.
    #[test]
    fn an_unsupported_link_notifies_only_the_tray_lane() {
        let harness = clipboard_harness(false);
        assert_eq!(
            collect(
                &harness,
                ClipboardEntry::Listener,
                Some("https://example.com/watch?v=1")
            ),
            ClipboardOutcome::Skipped
        );
        assert!(shown(&harness.sink).is_empty(), "the listener stays silent");

        assert_eq!(
            collect(
                &harness,
                ClipboardEntry::TrayPaste,
                Some("https://example.com/watch?v=1")
            ),
            ClipboardOutcome::Unrecognized { notified: true }
        );
        let notices = shown(&harness.sink);
        assert_eq!(notices.len(), 1, "the tray lane sent exactly one");
        assert_eq!(notices[0].text().title, "未能收藏剪贴板内容");
        assert_eq!(
            notices[0].text().body,
            "剪贴板里不是支持的链接，本次没有创建收藏。"
        );
        assert_eq!(notices[0].verdict(), Verdict::Notify);
        assert!(runs_of(&harness).is_empty(), "nothing was created");

        // The gates apply: a switch turned off holds the same
        // notification back (dispatched nowhere, never queued).
        let off = clipboard_harness(false);
        off.app
            .state::<SettingsStore>()
            .set_bool(crate::app::notification::dispatch::ENABLED_KEY, false)
            .expect("the switch writes");
        assert_eq!(
            collect(
                &off,
                ClipboardEntry::TrayPaste,
                Some("https://example.com/watch?v=1")
            ),
            ClipboardOutcome::Unrecognized { notified: false }
        );
        assert!(shown(&off.sink).is_empty());
    }

    /// The hostile defaults: a recognized link whose creation the
    /// engine refuses (`no_content_selected`) is logged, never
    /// notified, and creates nothing.
    #[test]
    fn a_refused_creation_is_logged_not_notified() {
        let harness = clipboard_harness(true);
        assert_eq!(
            collect(
                &harness,
                ClipboardEntry::TrayPaste,
                Some("clipboard://work/w-1")
            ),
            ClipboardOutcome::CreationRefused {
                code: "no_content_selected".to_owned()
            }
        );
        assert!(shown(&harness.sink).is_empty());
        assert!(runs_of(&harness).is_empty());
    }
}
