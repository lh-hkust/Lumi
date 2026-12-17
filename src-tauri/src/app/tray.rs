//! System tray and close-to-tray (T 0.4 / FR-SH-01, FR-SH-02).
//!
//! The tray is the resident face of the app (IA §4 "第二导航层"): the icon
//! lives for the whole process lifetime, its menu offers the four IA items
//! (打开主窗口 / 暂停/恢复全部 / 粘贴并收藏 / 退出), and closing the main
//! window hides it instead of terminating the process.
//!
//! ## Menu copy is the frontend's locale files
//!
//! Menu labels come from `src/locales/{zh-CN,en-US}.json` (`tray.*` keys,
//! plus `app.title` for the tooltip), embedded at compile time with
//! `include_str!`. That keeps a single source of copy — the frontend's
//! i18n resources — with the acknowledged cost that wording changes need a
//! recompile of the Rust side (the menu is built Rust-side, so this is the
//! only way to share the files). `scripts/check-i18n.sh` keeps both files
//! key-parity in step, and this module's tests pin every `tray.*` key.
//!
//! ## Close-to-tray
//!
//! `CloseRequested` on the main window is always prevented and re-routed
//! through [`handle_main_window_close`]: the `shell.close_behavior`
//! setting ("hide" default / "exit") is read *at close time* (a plain
//! `set_setting` IPC write changes the behavior without a restart), then
//! resolved against tray availability into hide / minimize / exit (see
//! [`CloseAction`]). The exit route goes through
//! [`shutdown::request_exit`](super::shutdown::request_exit) so the
//! exit-guard runs in one place.
//!
//! ## Linux degradation
//!
//! Some Linux window managers ship no StatusNotifierItem host, so the tray
//! icon would never appear. At startup [`resolve_tray_mode`] probes
//! `XDG_CURRENT_DESKTOP` and, for desktops known to lack a tray host,
//! degrades to [`TrayMode::NoTray`]: no tray icon is created and window
//! close *minimizes* the window instead of hiding it (a hidden window
//! with no tray to restore it would strand the app), with a `warn!` —
//! never a silent failure. The probe is a documented heuristic; an unknown
//! desktop is assumed to have a tray.

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

use crate::app::shutdown;
use crate::app::single_instance;
use crate::storage::settings::SettingsStore;

/// Tray icon id — also the lookup key for later menu/icon updates (the
/// badge paints through it: `super::tray_badge`).
pub(crate) const TRAY_ID: &str = "lumicatch-tray";

/// Menu item ids — stable identifiers the event dispatch matches on.
const MENU_ID_OPEN_MAIN: &str = "open-main";
const MENU_ID_PAUSE_RESUME: &str = "pause-resume";
const MENU_ID_PASTE_COLLECT: &str = "paste-collect";
const MENU_ID_QUIT: &str = "quit";

/// Settings key for the window-close behavior (FR-SH-02): `"hide"`
/// (default) or `"exit"`. Phase 0 has no settings UI — the value changes
/// through the `set_setting` IPC command.
pub(crate) const CLOSE_BEHAVIOR_KEY: &str = "shell.close_behavior";

/// Settings key holding the UI language — written by `src/i18n.ts`
/// (`LANGUAGE_SETTING_KEY` there); same constant, Rust spelling.
const UI_LANGUAGE_KEY: &str = "ui.language";

/// Default tray language: zh-CN, the locale README's default and fallback.
pub(crate) const DEFAULT_LANGUAGE: &str = "zh-CN";

/// Embedded locale documents — the SAME files the frontend bundles, so
/// tray copy and UI copy can never drift apart. Path anchor: moving
/// `src/locales/` without updating these include paths fails the build.
/// Shared with `super::notification`, whose copy is also read Rust-side.
pub(crate) const ZH_CN_LOCALE_JSON: &str = include_str!("../../../src/locales/zh-CN.json");
pub(crate) const EN_US_LOCALE_JSON: &str = include_str!("../../../src/locales/en-US.json");

/// The tray menu labels (and tooltip) for one language.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayTexts {
    open_main: String,
    /// The pause action's label — shown while the engine runs (U16-A1:
    /// the label names the action a click will perform).
    pause_all: String,
    /// The resume action's label — shown while the engine is paused
    /// (U16-A1: the label is the state — seeing "恢复全部" means paused).
    resume_all: String,
    paste_and_collect: String,
    quit: String,
    /// Tooltip text (`app.title` — the brand title, not a `tray.*` key).
    app_title: String,
}

/// The embedded locale document for a resolved language.
pub(crate) fn locale_document(language: &str) -> &'static str {
    match language {
        "en-US" => EN_US_LOCALE_JSON,
        _ => ZH_CN_LOCALE_JSON,
    }
}

/// Parses the embedded locale document for a resolved language.
pub(crate) fn document(language: &'static str) -> serde_json::Value {
    serde_json::from_str(locale_document(language))
        .expect("the embedded locale documents parse; the tray tests pin both")
}

/// Resolves the tray texts for a settings language value.
///
/// `zh-CN`/`en-US` load their document; any other value (including the
/// missing-key case) degrades to the zh-CN document — the default and
/// fallback language per `src/locales/README.md`. Errors only when an
/// embedded document fails to parse or misses a key — impossible while
/// the tests pin both invariants; callers log and degrade loudly.
fn tray_texts_for(language: &str) -> Result<TrayTexts, String> {
    let document: serde_json::Value = serde_json::from_str(locale_document(language))
        .map_err(|error| format!("the embedded locale document did not parse: {error}"))?;
    tray_texts_from(&document)
}

/// Extracts the `tray.*` labels (and `app.title`) from a parsed document.
fn tray_texts_from(document: &serde_json::Value) -> Result<TrayTexts, String> {
    Ok(TrayTexts {
        open_main: text_from(document, "tray.open_main")?,
        pause_all: text_from(document, "tray.pause_all")?,
        resume_all: text_from(document, "tray.resume_all")?,
        paste_and_collect: text_from(document, "tray.paste_and_collect")?,
        quit: text_from(document, "tray.quit")?,
        app_title: text_from(document, "app.title")?,
    })
}

/// Reads one dotted key ("tray.quit") as a string from a locale document.
pub(crate) fn text_from(document: &serde_json::Value, dotted_key: &str) -> Result<String, String> {
    dotted_key
        .split('.')
        .try_fold(document, |node, segment| node.get(segment))
        .and_then(|node| node.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("locale key `{dotted_key}` is missing or not a string"))
}

/// Maps a stored `ui.language` value onto a locale the tray supports.
///
/// Unknown values degrade to zh-CN with a `warn!` — degraded behavior is
/// logged, never silent — and a never-set key simply means the default.
pub(crate) fn resolve_language(stored: Option<&str>) -> &'static str {
    match stored {
        Some("zh-CN") => "zh-CN",
        Some("en-US") => "en-US",
        Some(unknown) => {
            tracing::warn!(
                value = unknown,
                "unknown ui.language value; the tray menu falls back to zh-CN"
            );
            DEFAULT_LANGUAGE
        }
        None => DEFAULT_LANGUAGE,
    }
}

/// Whether the tray runs in normal or degraded mode this process.
///
/// Managed as Tauri state at startup so the close handler can consult it
/// without process globals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayMode {
    /// Tray icon present; closing the main window hides it (FR-SH-02-A1).
    Tray,
    /// Linux WM without a tray host: no icon; window close minimizes.
    NoTray,
}

/// Resolves the tray mode for this process (Linux probe, see module docs).
fn resolve_tray_mode() -> TrayMode {
    #[cfg(target_os = "linux")]
    {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        if desktop_supports_tray(desktop.as_deref()) {
            TrayMode::Tray
        } else {
            // The degradation is the documented Linux fallback — logged,
            // never silent (phase package §四).
            tracing::warn!(
                desktop = desktop.as_deref().unwrap_or("<unset>"),
                "no system tray host on this desktop; degrading to no-tray mode \
                 (the main window close minimizes instead of hiding)"
            );
            TrayMode::NoTray
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        TrayMode::Tray
    }
}

/// Pure Linux-WM probe: does `XDG_CURRENT_DESKTOP` imply a tray host?
///
/// `XDG_CURRENT_DESKTOP` is a colon-separated segment list
/// (e.g. "Budgie:GNOME"). Desktops on the known-tray list win over the
/// no-tray list; an unset, empty, or unrecognized value assumes a tray
/// host — degradation is reserved for desktops *known* to lack one, so
/// unusual WMs keep the tray unless proven absent. Compiled on every
/// platform so its unit tests run in the Windows gate; only reachable at
/// runtime on Linux.
#[cfg_attr(
    all(not(target_os = "linux"), not(test)),
    expect(
        dead_code,
        reason = "linux-only runtime probe; kept compiled so its tests run everywhere"
    )
)]
fn desktop_supports_tray(desktop: Option<&str>) -> bool {
    /// Segments that always provide an SNI tray host.
    const TRAY_HOST_DESKTOPS: &[&str] =
        &["KDE", "XFCE", "MATE", "CINNAMON", "BUDGIE", "LXQT", "UNITY"];
    /// Segments that provide none by default (GNOME needs an extension).
    const NO_TRAY_DESKTOPS: &[&str] = &["GNOME"];

    let Some(value) = desktop else {
        return true;
    };
    let segments: Vec<&str> = value
        .split(':')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() {
        return true;
    }
    let matches_any = |known: &[&str]| {
        segments
            .iter()
            .any(|segment| known.iter().any(|name| segment.eq_ignore_ascii_case(name)))
    };
    if matches_any(TRAY_HOST_DESKTOPS) {
        true
    } else {
        !matches_any(NO_TRAY_DESKTOPS)
    }
}

/// Tray icon run-state (IA §4: 托盘图标显示运行状态).
///
/// Phase 0 ships [`TrayIconState::Idle`] only; the other variants are the
/// reserved vocabulary for Phase 1/2 call sites (scheduler in-flight /
/// circuit-breaker open) so the icon-state plumbing lands once and stays
/// stable. They are never constructed yet — hence the `expect` — and the
/// first phase that constructs them removes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TrayIconState {
    /// Idle: no runs in flight — the only Phase-0 state.
    #[default]
    Idle,
    /// At least one run in flight; scheduler call site lands in Phase 2.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "constructed by the Phase 2 scheduler")
    )]
    Downloading,
    /// Circuit breaker open (熔断); call site lands in Phase 2.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "constructed by the Phase 2 circuit breaker")
    )]
    CircuitBreaker,
}

/// Applies a run-state to the tray icon (skeleton, see [`TrayIconState`]).
///
/// Phase 0 maps every state to the bundled app icon — there are no
/// per-state assets yet; Phase 1/2 add them here (state → icon resource)
/// and call this from the scheduler / circuit breaker. The call sites to
/// wire then: run-start/run-finish in the queue, breaker state changes.
pub(crate) fn set_tray_icon_state<R: Runtime>(app: &AppHandle<R>, state: TrayIconState) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        tracing::warn!("cannot apply the tray icon state: the tray icon is unavailable");
        return;
    };
    let Some(icon) = app.default_window_icon() else {
        tracing::warn!("cannot apply the tray icon state: no bundled icon");
        return;
    };
    if let Err(error) = tray.set_icon(Some(icon.clone())) {
        tracing::warn!(
            error = %error,
            state = ?state,
            "failed to apply the tray icon state"
        );
    } else {
        tracing::debug!(state = ?state, "tray icon state applied");
    }
}

/// What a tray menu event asks the app to do.
///
/// Pure mapping from menu-item id so the dispatch logic is unit-testable
/// without a running app; the event handler only forwards to the
/// direct-callable functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMenuAction {
    OpenMain,
    /// 暂停/恢复全部 (IA §4 / U16-A1): toggle the engine's global pause —
    /// queued runs hold at the gate, in-flight runs run to their
    /// terminals; the menu label flips to the pending action.
    PauseResume,
    /// 粘贴并收藏 (IA §4 / T 4.1): read the clipboard, silently create —
    /// the `app::clipboard` lane (no window raised).
    PasteCollect,
    Quit,
    /// The unknown ids.
    Ignored,
}

/// Maps a menu-item id to its action — the tray event dispatcher's brain.
fn menu_action(menu_id: &str) -> TrayMenuAction {
    match menu_id {
        MENU_ID_OPEN_MAIN => TrayMenuAction::OpenMain,
        MENU_ID_PAUSE_RESUME => TrayMenuAction::PauseResume,
        MENU_ID_PASTE_COLLECT => TrayMenuAction::PasteCollect,
        MENU_ID_QUIT => TrayMenuAction::Quit,
        _ => TrayMenuAction::Ignored,
    }
}

/// Tray menu command: raise the main window (IA §4 打开主窗口: 显示并聚焦).
///
/// Direct-callable and unit-tested through
/// [`single_instance::focus_main_window`]; the menu event handler only
/// forwards here.
pub(crate) fn open_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = single_instance::focus_main_window(app) {
        tracing::warn!(error = %error, "the tray menu failed to open the main window");
    }
}

/// Builds the four-item tray menu (IA §4) in the given language.
///
/// 暂停/恢复全部 is live (U16-A1): enabled, and its label names the
/// action a click will perform — `pause_all` while the engine runs,
/// `resume_all` while it is paused (the label is the state, the
/// Dropbox/qBittorrent tray caliber). 粘贴并收藏 went live with T 4.1
/// (the clipboard collect lane in `app::clipboard`).
fn build_menu<R: Runtime>(
    app: &AppHandle<R>,
    texts: &TrayTexts,
    paused: bool,
) -> tauri::Result<Menu<R>> {
    let open_main =
        MenuItem::with_id(app, MENU_ID_OPEN_MAIN, &texts.open_main, true, None::<&str>)?;
    let pause_resume = MenuItem::with_id(
        app,
        MENU_ID_PAUSE_RESUME,
        if paused {
            &texts.resume_all
        } else {
            &texts.pause_all
        },
        true,
        None::<&str>,
    )?;
    let paste_and_collect = MenuItem::with_id(
        app,
        MENU_ID_PASTE_COLLECT,
        &texts.paste_and_collect,
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, MENU_ID_QUIT, &texts.quit, true, None::<&str>)?;
    Menu::with_items(app, &[&open_main, &pause_resume, &paste_and_collect, &quit])
}

/// Startup entry (step 3 of the fixed sequence): resolve the tray mode,
/// then create the icon + menu.
///
/// Degrades instead of panicking: a creation failure is logged and the
/// app continues without a tray (window close still follows the
/// `shell.close_behavior` setting; the mode state keeps the close
/// handler truthful about what exists).
pub(crate) fn init<R: Runtime>(app: &AppHandle<R>) {
    let mode = resolve_tray_mode();
    app.manage(mode);
    if mode == TrayMode::NoTray {
        // resolve_tray_mode already warned on Linux; this line is the
        // mode's own trace record.
        tracing::info!("running without a system tray (degraded mode)");
        return;
    }
    if let Err(error) = create_tray(app) {
        tracing::error!(
            error = %error,
            "failed to create the system tray; continuing without one"
        );
    }
}

/// Creates the tray icon with its localized menu.
///
/// Reads `ui.language` synchronously — the startup sequence owns the
/// documented one-shot synchronous storage window (the store open in
/// `init_config`, the settings reads in `logging::finalize`), and this
/// read joins that window instead of inventing an async detour that
/// setup cannot await.
fn create_tray<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let language = language_at_startup(app);
    let texts = tray_texts_for(language)?;
    // U16-A1: the tray is built before the engine exists (the fixed
    // startup sequence), so the label's first render reads the same
    // settings row the engine application applies moments later — the
    // two agree, and every post-startup refresh reads the engine (the
    // live truth).
    let paused = paused_at_startup(app);
    let menu = build_menu(app, &texts, paused).map_err(|error| error.to_string())?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        // Left click raises the window (IA §4), so the menu must not
        // swallow it; right click opens the menu (Windows convention).
        .show_menu_on_left_click(false)
        .tooltip(&texts.app_title)
        .on_menu_event(|app, event| match menu_action(event.id().as_ref()) {
            TrayMenuAction::OpenMain => open_main_window(app),
            // U16-A1: the toggle lane never raises a window (the
            // paste-collect caliber); the async half — the settings
            // write, the menu re-render, the badge repaint — rides the
            // async runtime.
            TrayMenuAction::PauseResume => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    toggle_pause_resume(&app).await;
                });
            }
            // IA §4: read the clipboard → silently create (no window
            // raised); the whole lane lives in `app::clipboard`.
            TrayMenuAction::PasteCollect => crate::app::clipboard::paste_and_collect(app),
            TrayMenuAction::Quit => shutdown::request_exit(app),
            TrayMenuAction::Ignored => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    } else {
        tracing::warn!("no bundled icon found; the tray icon may not be visible");
    }
    builder.build(app).map_err(|error| error.to_string())?;

    // Apply the initial (Phase-0 only) run-state through the same skeleton
    // the later phases call, so the path is exercised from day one.
    set_tray_icon_state(app, TrayIconState::Idle);

    tracing::info!(language = language, "system tray initialized with menu");
    Ok(())
}

/// Reads the menu language at startup: `ui.language` from the managed
/// store, degraded to zh-CN (with a warn) when the store or value is
/// unusable — the tray still needs *a* language, so this never fails.
fn language_at_startup<R: Runtime>(app: &AppHandle<R>) -> &'static str {
    let Some(store) = app.try_state::<SettingsStore>() else {
        tracing::warn!("the settings store is unavailable; the tray menu defaults to zh-CN");
        return DEFAULT_LANGUAGE;
    };
    match store.get_string(UI_LANGUAGE_KEY) {
        Ok(stored) => resolve_language(stored.as_deref()),
        Err(error) => {
            tracing::warn!(
                error = %error,
                "could not read ui.language; the tray menu defaults to zh-CN"
            );
            DEFAULT_LANGUAGE
        }
    }
}

/// The pause toggle's one action (U16-A1 / TODO-B2-01): flip the
/// engine's global pause. Persist first, then apply — a failed write
/// leaves both the stored bit and the live gate untouched (the settings
/// command's order); then re-render the two tray surfaces: the menu
/// label (and tooltip) through the refresh path, the icon's pause mark
/// through the composed badge repaint (which re-composes the tooltip
/// last, so it must run after the menu refresh). The tray lane never
/// raises a window (the paste-collect caliber) and never posts a
/// notification — the user acted; the immediate visual change is the
/// confirmation (静默无干扰).
pub(crate) async fn toggle_pause_resume<R: Runtime>(app: &AppHandle<R>) {
    let Some(engine) = app.try_state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>()
    else {
        tracing::warn!("the pause toggle found no engine; nothing to pause");
        return;
    };
    let target = !engine.is_paused();
    // Persist-then-apply: the row lands first, so a failed write
    // leaves the live engine untouched (they can never diverge through
    // this lane).
    let store_app = app.clone();
    let persisted = tauri::async_runtime::spawn_blocking(move || {
        let store = store_app.state::<SettingsStore>();
        store.set_bool(
            crate::core::acquisition::throttle::PAUSED_SETTING_KEY,
            target,
        )
    })
    .await;
    match persisted {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(
                error = %error,
                "the pause bit could not be persisted; the live engine is untouched"
            );
            return;
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "the pause persistence task failed; the live engine is untouched"
            );
            return;
        }
    }
    engine.set_paused(target);
    // The label re-render (the item's text flips to the pending action)
    // and the composed icon repaint (the pause mark paints on or off).
    if let Err(error) = refresh_menu(app).await {
        tracing::warn!(
            error = %error,
            "the tray menu could not be re-rendered after the pause toggle"
        );
    }
    super::tray_badge::repaint(app).await;
}

/// Reads the persisted pause bit at startup (U16-A1): the tray is built
/// before the engine exists (the fixed startup sequence), so the label's
/// first render reads the same settings row the engine application
/// applies moments later — the two agree; every post-startup refresh
/// reads the engine instead. A missing or damaged row (or a missing
/// store) keeps the documented default: running.
fn paused_at_startup<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(store) = app.try_state::<SettingsStore>() else {
        return false;
    };
    crate::core::acquisition::throttle::persisted_paused(&store).unwrap_or(false)
}

/// Rebuilds the tray menu after a language switch (FR-SH-08 联动).
///
/// Driven by the `refresh_tray_menu` IPC command: reads the persisted
/// `ui.language`, builds the menu in that language, and swaps it onto the
/// existing tray icon (handlers survive — the dispatch is id-stable). A
/// no-op returning `Ok` in degraded no-tray mode: there is nothing to
/// rebuild, and the frontend must not error on Linux.
pub(crate) async fn refresh_menu<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if tray_mode_of(app) == TrayMode::NoTray {
        tracing::debug!("no tray to refresh in no-tray mode");
        return Ok(());
    }
    let language = read_language(app).await?;
    let texts = tray_texts_for(language)?;
    let tray: TrayIcon<R> = app
        .tray_by_id(TRAY_ID)
        .ok_or_else(|| "the system tray is unavailable".to_owned())?;
    // U16-A1: the label renders the engine's live pause state (the
    // refresh runs post-startup, where the engine always exists in the
    // live app; a harness without one reads the running default).
    let menu = build_menu(app, &texts, engine_paused(app)).map_err(|error| error.to_string())?;
    tray.set_menu(Some(menu))
        .map_err(|error| error.to_string())?;
    // The tooltip carries the localized app title; keep it in step with the
    // menu so the tray never mixes languages. Unsupported on Linux (no-op).
    if let Err(error) = tray.set_tooltip(Some(texts.app_title.as_str())) {
        tracing::warn!(
            error = %error,
            "could not update the tray tooltip after a language switch"
        );
    }
    tracing::info!(
        language = language,
        "tray menu rebuilt (the labels re-read: language + engine pause state)"
    );
    Ok(())
}

/// Reads `ui.language` through the blocking pool (IPC context — the same
/// discipline as the settings commands), degraded like the startup read.
pub(crate) async fn read_language<R: Runtime>(app: &AppHandle<R>) -> Result<&'static str, String> {
    let app = app.clone();
    let stored = tauri::async_runtime::spawn_blocking(move || {
        let store = app
            .try_state::<SettingsStore>()
            .ok_or_else(|| "the settings store is not available".to_owned())?;
        store
            .get_string(UI_LANGUAGE_KEY)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("the language read task failed: {error}"))??;
    Ok(resolve_language(stored.as_deref()))
}

/// The tray mode this process runs in (managed at [`init`]); a missing
/// state (init-order bug) reads as [`TrayMode::Tray`] — the spec default
/// on Windows/macOS — so the close handler still behaves.
fn tray_mode_of<R: Runtime>(app: &AppHandle<R>) -> TrayMode {
    app.try_state::<TrayMode>()
        .map(|mode| *mode)
        .unwrap_or(TrayMode::Tray)
}

/// The engine's pause state for the menu label (U16-A1); `false`
/// without a managed engine (a harness that runs no engine — the
/// running default, never a panic).
fn engine_paused<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>()
        .is_some_and(|engine| engine.is_paused())
}

/// Parsed `shell.close_behavior` setting (FR-SH-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CloseBehavior {
    /// Hide the window; the process and tray stay alive (the default).
    #[default]
    Hide,
    /// Terminate the process on window close.
    Exit,
}

impl CloseBehavior {
    /// Recognized setting values, in `[hide, exit]` order.
    const VALUES: [&str; 2] = ["hide", "exit"];

    /// Parses a stored value: `None`/`"hide"` → [`CloseBehavior::Hide`],
    /// `"exit"` → [`CloseBehavior::Exit`]. Any other string degrades to
    /// the default — the caller warns about the invalid value.
    fn from_setting_value(value: Option<&str>) -> Self {
        match value {
            Some("exit") => Self::Exit,
            _ => Self::Hide,
        }
    }
}

/// What the close handler actually does (behavior × tray availability).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    /// Hide the window: process alive, tray visible, no taskbar button.
    Hide,
    /// No-tray degradation: minimize (window stays taskbar-reachable).
    Minimize,
    /// Terminate through the exit guard.
    Exit,
}

impl CloseAction {
    /// Pure resolution: the exit setting is honored regardless of tray
    /// availability (an explicit user choice never depends on the tray),
    /// while the hide default degrades to minimize without one.
    fn resolve(behavior: CloseBehavior, mode: TrayMode) -> Self {
        match behavior {
            CloseBehavior::Exit => Self::Exit,
            CloseBehavior::Hide => match mode {
                TrayMode::Tray => Self::Hide,
                TrayMode::NoTray => Self::Minimize,
            },
        }
    }
}

/// Handles `CloseRequested` on the main window (FR-SH-02).
///
/// The default close was already prevented by the caller
/// (the window-event router in `super`); this reads the setting *at close
/// time*, resolves the action, and applies it. The read goes through the
/// blocking pool so the event loop never touches SQLite; every degraded
/// outcome is logged and falls back to the default (hide) — a broken
/// settings read must not strand or kill the app.
pub(crate) fn handle_main_window_close<R: Runtime>(window: &tauri::Window<R>) {
    let app = window.app_handle().clone();
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        let behavior = read_close_behavior(&app).await;
        let action = CloseAction::resolve(behavior, tray_mode_of(&app));
        match action {
            CloseAction::Hide => {
                if let Err(error) = window.hide() {
                    tracing::warn!(error = %error, "failed to hide the main window to the tray");
                } else {
                    tracing::debug!("main window hidden to the tray");
                }
            }
            CloseAction::Minimize => {
                if let Err(error) = window.minimize() {
                    tracing::warn!(error = %error, "failed to minimize the main window");
                } else {
                    tracing::debug!("main window minimized (no-tray mode)");
                }
            }
            CloseAction::Exit => {
                tracing::debug!("window close exits per shell.close_behavior");
                shutdown::request_exit(&app);
            }
        }
    });
}

/// Reads `shell.close_behavior` at close time through the blocking pool,
/// degrading to the default (hide) on every failure — logged, not silent.
async fn read_close_behavior<R: Runtime>(app: &AppHandle<R>) -> CloseBehavior {
    let app = app.clone();
    let stored = tauri::async_runtime::spawn_blocking(move || {
        let store = app
            .try_state::<SettingsStore>()
            .ok_or_else(|| "the settings store is not available".to_owned())?;
        store
            .get_string(CLOSE_BEHAVIOR_KEY)
            .map_err(|error| error.to_string())
    })
    .await;
    match stored {
        Ok(Ok(value)) => {
            if let Some(raw) = value.as_deref() {
                if !CloseBehavior::VALUES.contains(&raw) {
                    tracing::warn!(
                        value = raw,
                        "invalid shell.close_behavior value; falling back to the default (hide)"
                    );
                }
            }
            CloseBehavior::from_setting_value(value.as_deref())
        }
        Ok(Err(error)) => {
            tracing::warn!(
                error = %error,
                "could not read shell.close_behavior; falling back to the default (hide)"
            );
            CloseBehavior::default()
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "the close-behavior read task failed; falling back to the default (hide)"
            );
            CloseBehavior::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // Locale embedding (FR-SH-01-A1 menu copy / FR-SH-08 bilingual)
    // ------------------------------------------------------------------

    /// Both embedded documents parse and carry every tray.* key plus
    /// app.title — the compile-time pin that keeps the Rust embed in
    /// step with the frontend's locale files.
    #[test]
    fn embedded_locales_parse_with_all_tray_keys() {
        for language in ["zh-CN", "en-US"] {
            let texts =
                tray_texts_for(language).unwrap_or_else(|error| panic!("{language}: {error}"));
            for label in [
                &texts.open_main,
                &texts.pause_all,
                &texts.resume_all,
                &texts.paste_and_collect,
                &texts.quit,
                &texts.app_title,
            ] {
                assert!(!label.is_empty(), "{language}: empty tray label");
            }
        }
    }

    /// The zh-CN menu copy matches the locale file verbatim (T 0.7 keys;
    /// U16-A1's split pair: the label names the pending action).
    #[test]
    fn zh_cn_tray_texts_match_the_locale_file() {
        let texts = tray_texts_for("zh-CN").expect("zh-CN parses");
        assert_eq!(texts.open_main, "打开主窗口");
        assert_eq!(texts.pause_all, "暂停全部");
        assert_eq!(texts.resume_all, "恢复全部");
        assert_eq!(texts.paste_and_collect, "粘贴并收藏");
        assert_eq!(texts.quit, "退出");
    }

    /// The en-US menu copy matches the locale file verbatim.
    #[test]
    fn en_us_tray_texts_match_the_locale_file() {
        let texts = tray_texts_for("en-US").expect("en-US parses");
        assert_eq!(texts.open_main, "Open Main Window");
        assert_eq!(texts.pause_all, "Pause All");
        assert_eq!(texts.resume_all, "Resume All");
        assert_eq!(texts.paste_and_collect, "Paste & Collect");
        assert_eq!(texts.quit, "Quit");
    }

    /// Unknown or missing language values degrade to zh-CN — the default
    /// and fallback language — never to bare keys.
    #[test]
    fn unknown_languages_fall_back_to_zh_cn() {
        let fallback = tray_texts_for("fr-FR").expect("fallback parses");
        assert_eq!(fallback, tray_texts_for("zh-CN").expect("zh-CN parses"));
        assert_eq!(resolve_language(None), "zh-CN");
        assert_eq!(resolve_language(Some("zh-CN")), "zh-CN");
        assert_eq!(resolve_language(Some("en-US")), "en-US");
        assert_eq!(resolve_language(Some("klingon")), "zh-CN");
    }

    /// A missing key in a parsed document is an explicit error, so a
    /// drifted locale file fails loudly at menu build, not as a bare key.
    #[test]
    fn missing_tray_key_is_an_error() {
        let document: serde_json::Value =
            serde_json::json!({"app": {"title": "x"}, "tray": {"quit": "退出"}});
        let error = tray_texts_from(&document).expect_err("keys are missing");
        assert!(
            error.contains("tray.open_main"),
            "error names the key: {error}"
        );
    }

    // ------------------------------------------------------------------
    // Menu structure (FR-SH-01-A1 four items, placeholders disabled)
    // ------------------------------------------------------------------

    /// The menu carries the four IA items in order, all enabled, in both
    /// languages and both pause states — and the pause item's label
    /// names the action a click will perform (`pause_all` while
    /// running, `resume_all` while paused: the label is the state —
    /// U16-A1's dynamic-label caliber) — direct-called against the mock
    /// runtime.
    #[test]
    fn menu_renders_pause_label_by_state() {
        let app = tauri::test::mock_app();
        for language in ["zh-CN", "en-US"] {
            let texts = tray_texts_for(language).expect("locale parses");
            for (paused, expected) in [(false, &texts.pause_all), (true, &texts.resume_all)] {
                let menu = build_menu(app.handle(), &texts, paused).expect("menu builds");
                let items = menu.items().expect("items are readable");
                assert_eq!(items.len(), 4, "{language}: four IA items");

                let labels: Vec<String> = items
                    .iter()
                    .map(|item| {
                        item.as_menuitem()
                            .expect("every tray item is a plain menu item")
                            .text()
                            .expect("label is readable")
                    })
                    .collect();
                assert_eq!(
                    labels,
                    [
                        texts.open_main.clone(),
                        expected.clone(),
                        texts.paste_and_collect.clone(),
                        texts.quit.clone(),
                    ],
                    "{language}, paused={paused}: IA §4 order 打开主窗口/暂停恢复/粘贴收藏/退出"
                );

                let enabled: Vec<bool> = items
                    .iter()
                    .map(|item| {
                        item.as_menuitem()
                            .expect("plain menu item")
                            .is_enabled()
                            .expect("enabled state is readable")
                    })
                    .collect();
                assert_eq!(
                    enabled,
                    [true, true, true, true],
                    "{language}, paused={paused}: every item live (U16-A1 lit the pause item)"
                );
            }
        }
    }

    // ------------------------------------------------------------------
    // Menu dispatch (FR-SH-01-H1 routing)
    // ------------------------------------------------------------------

    #[test]
    fn menu_ids_map_to_actions() {
        assert_eq!(menu_action("open-main"), TrayMenuAction::OpenMain);
        assert_eq!(menu_action("pause-resume"), TrayMenuAction::PauseResume);
        assert_eq!(menu_action("paste-collect"), TrayMenuAction::PasteCollect);
        assert_eq!(menu_action("quit"), TrayMenuAction::Quit);
        // Unknown ids must not act.
        assert_eq!(menu_action("anything-else"), TrayMenuAction::Ignored);
    }

    // ------------------------------------------------------------------
    // The pause toggle lane (U16-A1: engine + persistence, no window)
    // ------------------------------------------------------------------

    /// A defaults source that always answers the default options —
    /// the tray-lane engine fixture's collaborator.
    struct FixedSource;

    impl crate::core::acquisition::OptionsSource for FixedSource {
        fn defaults(
            &self,
        ) -> Result<crate::core::acquisition::DownloadOptions, crate::storage::database::DbError>
        {
            Ok(crate::core::acquisition::DownloadOptions::default())
        }

        fn redownload_missing(&self) -> Result<bool, crate::storage::database::DbError> {
            Ok(false)
        }
    }

    /// A minimal live engine for the tray-lane tests: an empty registry,
    /// the real downloader, an in-memory library, and the in-memory task
    /// store — the collaborators the pause lane touches (the gate), with
    /// zero platform surface.
    fn tray_lane_engine() -> std::sync::Arc<crate::core::acquisition::WorkEngine> {
        let registry = crate::platform::AdapterRegistry::new();
        let downloader = crate::storage::download::StreamingDownloader::new(Default::default())
            .expect("the downloader constructs");
        let library = crate::storage::library::LibraryStore::new(
            crate::storage::database::Database::open_in_memory().expect("in-memory db"),
            std::env::temp_dir(),
        )
        .expect("the library store opens");
        let tasks = std::sync::Arc::new(crate::core::acquisition::TaskModelStore::new(
            crate::storage::database::Database::open_in_memory().expect("in-memory db"),
        ));
        std::sync::Arc::new(crate::core::acquisition::WorkEngine::new(
            std::sync::Arc::new(registry),
            std::sync::Arc::new(downloader),
            std::sync::Arc::new(library),
            std::sync::Arc::new(FixedSource),
            tasks,
        ))
    }

    /// U16-A1: one toggle pauses the engine and persists the row; the
    /// second toggle resumes and persists the flip back — the
    /// persist-then-apply order keeps the stored bit and the live gate
    /// in step through the lane (the toggle runs without a tray icon;
    /// the menu-label half is `menu_renders_pause_label_by_state`
    /// above, the icon mark's half is the tray_badge suite).
    #[test]
    fn pause_action_toggles_engine_and_persists() {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
        app.manage(tray_lane_engine());
        let engine = app.state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>();
        assert!(!engine.is_paused(), "the fresh engine runs");

        tauri::async_runtime::block_on(toggle_pause_resume(app.handle()));
        assert!(engine.is_paused(), "the toggle paused the engine");
        {
            let store = app.state::<SettingsStore>();
            assert_eq!(
                store
                    .get_bool(crate::core::acquisition::throttle::PAUSED_SETTING_KEY)
                    .expect("the row reads"),
                Some(true),
                "the pause bit persisted (download.paused = 1)"
            );
        }

        tauri::async_runtime::block_on(toggle_pause_resume(app.handle()));
        assert!(!engine.is_paused(), "the second toggle resumed the engine");
        {
            let store = app.state::<SettingsStore>();
            assert_eq!(
                store
                    .get_bool(crate::core::acquisition::throttle::PAUSED_SETTING_KEY)
                    .expect("the row reads"),
                Some(false),
                "the resume bit persisted (download.paused = 0)"
            );
        }
    }

    // ------------------------------------------------------------------
    // Close behavior (FR-SH-02-A1/A2)
    // ------------------------------------------------------------------

    #[test]
    fn close_behavior_parses_setting_values() {
        assert_eq!(CloseBehavior::from_setting_value(None), CloseBehavior::Hide);
        assert_eq!(
            CloseBehavior::from_setting_value(Some("hide")),
            CloseBehavior::Hide
        );
        assert_eq!(
            CloseBehavior::from_setting_value(Some("exit")),
            CloseBehavior::Exit
        );
        // Invalid values degrade to the default, never panic.
        assert_eq!(
            CloseBehavior::from_setting_value(Some("bogus")),
            CloseBehavior::Hide
        );
    }

    #[test]
    fn close_action_resolves_behavior_against_tray_mode() {
        use CloseAction::*;
        // Default path: hide with a tray (FR-SH-02-A1).
        assert_eq!(
            CloseAction::resolve(CloseBehavior::Hide, TrayMode::Tray),
            Hide
        );
        // Linux degradation: minimize instead of hide.
        assert_eq!(
            CloseAction::resolve(CloseBehavior::Hide, TrayMode::NoTray),
            Minimize
        );
        // The explicit exit setting wins with and without a tray
        // (FR-SH-02-A2) — an explicit choice never depends on the tray.
        assert_eq!(
            CloseAction::resolve(CloseBehavior::Exit, TrayMode::Tray),
            Exit
        );
        assert_eq!(
            CloseAction::resolve(CloseBehavior::Exit, TrayMode::NoTray),
            Exit
        );
    }

    // ------------------------------------------------------------------
    // Linux WM probe (degradation decision)
    // ------------------------------------------------------------------

    #[test]
    fn linux_probe_detects_tray_hosts() {
        // Known tray hosts — including multi-segment desktops.
        for desktop in [
            "KDE",
            "xfce",
            "MATE",
            "Cinnamon",
            "Budgie:GNOME",
            "LXQt",
            "unity",
        ] {
            assert!(
                desktop_supports_tray(Some(desktop)),
                "{desktop} has a tray host"
            );
        }
        // Desktops without a tray host by default.
        for desktop in ["GNOME", "ubuntu:GNOME"] {
            assert!(
                !desktop_supports_tray(Some(desktop)),
                "{desktop} has no tray host"
            );
        }
        // Unset/empty/unknown values assume a tray host: degradation is
        // reserved for desktops known to lack one.
        assert!(desktop_supports_tray(None));
        assert!(desktop_supports_tray(Some("")));
        assert!(desktop_supports_tray(Some("   ")));
        assert!(desktop_supports_tray(Some("sway")));
    }

    // ------------------------------------------------------------------
    // Refresh IPC path (FR-SH-08 联动)
    // ------------------------------------------------------------------

    /// In no-tray mode the refresh is an Ok no-op: the frontend may call
    /// it on Linux without erroring.
    #[test]
    fn refresh_menu_is_a_noop_in_no_tray_mode() {
        let app = tauri::test::mock_app();
        app.manage(TrayMode::NoTray);
        app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
        tauri::async_runtime::block_on(refresh_menu(app.handle()))
            .expect("no-tray refresh is a no-op");
    }

    /// Without a tray (and outside no-tray mode) the refresh errors —
    /// loudly, not as a silent no-op.
    #[test]
    fn refresh_menu_errors_without_a_tray() {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
        let error = tauri::async_runtime::block_on(refresh_menu(app.handle()))
            .expect_err("tray missing is an error");
        assert!(error.contains("tray"), "error names the tray: {error}");
    }

    /// Without the managed settings store the refresh fails readably
    /// (language unknown), never panics.
    #[test]
    fn refresh_menu_without_store_fails_readably() {
        let app = tauri::test::mock_app();
        let error =
            tauri::async_runtime::block_on(refresh_menu(app.handle())).expect_err("no store");
        assert!(
            error.contains("settings store"),
            "error names the store: {error}"
        );
    }

    // ------------------------------------------------------------------
    // Icon state vocabulary (reserved Phase 1/2 states)
    // ------------------------------------------------------------------

    /// The full reserved vocabulary flows through the (skeleton) apply
    /// path: with no tray icon on the mock app each state degrades to a
    /// warn and returns — constructing every variant keeps the Phase 1/2
    /// vocabulary exhaustive and exercised.
    #[test]
    fn icon_state_vocabulary_is_complete() {
        assert_eq!(TrayIconState::default(), TrayIconState::Idle);
        let app = tauri::test::mock_app();
        for state in [
            TrayIconState::Idle,
            TrayIconState::Downloading,
            TrayIconState::CircuitBreaker,
        ] {
            set_tray_icon_state(app.handle(), state);
            assert!(!format!("{state:?}").is_empty());
        }
    }
}
