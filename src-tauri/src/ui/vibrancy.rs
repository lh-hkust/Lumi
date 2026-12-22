//! Native vibrancy (M7 T7.3) — the three-state chrome material machine.
//!
//! Design authority: `docs/explanation/vibrancy-design.md` (Lead-approved;
//! rulings D-1..D-5). Governance ledger: `phases/evidence/m7/t7.3/`.
//!
//! # The three states
//!
//! * `native` — the OS composites the material (Windows 11 Mica on the
//!   OFFICIAL DWM backdrop path only, build >= 22523; macOS NSVisualEffectView
//!   vibrancy, Sidebar material). The frontend's `html[data-vibrancy=native]`
//!   token block turns the static chrome translucent so the material shows.
//! * `css` — the M6 pure-CSS chrome (the shipped v1.5.0 baseline). Every
//!   unsupported lane and every apply failure lands here: the degradation is
//!   a complete experience, never a broken one (design §3/§5.4).
//! * `opaque` — `prefers-reduced-transparency` (the OS accessibility signal,
//!   reported by the frontend): no translucency at all, sheen dropped.
//!
//! # Policy gates (Lead rulings)
//!
//! D-1: Windows uses Mica only — Acrylic/blur stay unreachable (their
//! real-time blur and the crate's documented drag/resize lag conflict with
//! the minimal-resource stance). D-2: the crate's undocumented Win11 21H2 mica lane
//! (build 22000-22522, `DWMWA_MICA_EFFECT=1029`) is NOT enabled: the app
//! pre-gates on build >= 22523 with the SAME version source the crate uses
//! internally (`windows-version`), keeping one detection authority; Win10
//! always degrades to CSS. D-3: the `ui.vibrancy` row is binary on/off,
//! default on (a missing row means on; a corrupt row degrades to css with a
//! warn — the corrupted-row stance of `window_theme`). D-4: the MAIN window
//! only — the login window keeps its opaque M6 chrome.
//!
//! # Apply-and-fallback (single authority)
//!
//! The app does not re-implement the crate's capability detection: it applies
//! and maps the crate's `Error` onto the css fallback (design §3.2). The one
//! app-side gate is the D-2 build policy. `NotMainThread` retries once on the
//! main-thread dispatch sink; every other error degrades immediately, warn-
//! logged, never blocking the UI (the `window_theme` warn-and-continue stance).
//!
//! # Threading
//!
//! Boot ([`init`]) runs on the MAIN thread inside setup (after the startup
//! sequence opened the settings store, BEFORE the window is shown) and applies
//! directly. The IPC path ([`sync_vibrancy`]) runs off-main and dispatches to
//! the main thread through `run_on_main_thread` + a oneshot (AppKit requires
//! the main thread; the dispatch keeps Windows consistent).
//!
//! # Testability
//!
//! [`VibrancySink`] is the seam (the `WindowThemeSink` pattern of
//! `window_theme`): production dispatches to the main window; the table-driven
//! suite drives [`decide`] / [`apply_decision`] with recording sinks and
//! scripted failures, and the IPC shape on the mock runtime — no WebView.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave map_vibrancy_error: the native-chrome error mapping is consumed by the desktop apply lane (macOS/Windows); the mobile shell's chrome is the CSS face.
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::sync::Mutex;

use async_trait::async_trait;
use serde::Serialize;
use tauri::{Emitter, Manager, Runtime, WebviewWindow};

use crate::storage::settings::SettingsStore;

/// Settings-table key holding the binary native-vibrancy preference (D-3).
/// The frontend writes it through the generic `set_setting` path (the
/// `ui.theme` stance); this module reads it at boot and on every sync.
pub const VIBRANCY_SETTING_KEY: &str = "ui.vibrancy";

/// The official DWM backdrop-type gate (D-2): `DWMWA_SYSTEMBACKDROP_TYPE`
/// landed in build 22523; shipping Win11 22H2 is 22621. Below this the crate
/// would fall back to the undocumented 21H2 mica lane — the ruling excludes
/// it, so the app degrades to CSS instead of calling apply at all.
pub const OFFICIAL_MICA_MIN_BUILD: u32 = 22523;

/// The Tauri event carrying a state change to the frontend (the boot query
/// and every sync return the view directly; the event covers later lanes).
pub const VIBRANCY_STATE_EVENT: &str = "vibrancy_state_changed";

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The three chrome-material states (design §3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VibrancyKind {
    Native,
    Css,
    Opaque,
}

impl VibrancyKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Css => "css",
            Self::Opaque => "opaque",
        }
    }

    /// The IPC view of this kind with an optional diagnostic reason.
    fn view(self, reason: Option<String>) -> VibrancyStateView {
        VibrancyStateView {
            state: self.as_str(),
            reason,
        }
    }

    fn from_str_lossy(value: &str) -> Self {
        match value {
            "native" => Self::Native,
            "opaque" => Self::Opaque,
            _ => Self::Css,
        }
    }
}

/// The IPC/event view of the current state. `reason` is a stable diagnostic
/// code (logging + the settings hint), never user-facing copy.
#[derive(Clone, Debug, Serialize)]
pub struct VibrancyStateView {
    pub state: &'static str,
    pub reason: Option<String>,
}

impl VibrancyStateView {
    fn css(reason: &str) -> Self {
        Self {
            state: "css",
            reason: Some(reason.to_owned()),
        }
    }

    fn kind(&self) -> VibrancyKind {
        VibrancyKind::from_str_lossy(self.state)
    }
}

/// The managed authoritative state (one writer: the sync/init paths).
pub struct VibrancyState(pub Mutex<VibrancyStateView>);

// ---------------------------------------------------------------------------
// Policy (pure, table-testable)
// ---------------------------------------------------------------------------

/// The chrome mode the material follows — the SAME strict resolved domain as
/// `window_theme::forced_theme_for_preference` (themes.md §4.3): the frontend
/// passes the resolved mode, never the raw persisted preset row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeMode {
    Light,
    Dark,
    System,
}

/// Parses the IPC mode argument; anything else is a readable type error
/// (the `forced_theme_for_preference` contract, never a silent coercion).
pub fn parse_chrome_mode(preference: &str) -> Result<ChromeMode, String> {
    match preference {
        "light" => Ok(ChromeMode::Light),
        "dark" => Ok(ChromeMode::Dark),
        "system" => Ok(ChromeMode::System),
        other => Err(format!(
            "unknown vibrancy mode {other:?}; expected light/dark/system (the resolved chrome domain)"
        )),
    }
}

/// The compile-time platform lane (the crate's own cfg gates mirror this).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Macos,
    Other,
}

/// The platform this binary was built for.
pub fn current_platform() -> Platform {
    #[cfg(target_os = "windows")]
    return Platform::Windows;
    #[cfg(target_os = "macos")]
    return Platform::Macos;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    return Platform::Other;
}

/// The Windows build number, read through the SAME crate window-vibrancy
/// uses internally (one detection authority; the direct pin adds only an
/// edge — 0.1.7 was already in the lock). Non-Windows: None.
pub fn windows_build() -> Option<u32> {
    #[cfg(target_os = "windows")]
    return Some(windows_version::OsVersion::current().build);
    #[cfg(not(target_os = "windows"))]
    return None;
}

/// The binary `ui.vibrancy` preference (D-3): a missing row defaults to ON;
/// a present-but-illegal row degrades to OFF with a warn (the hostile-row
/// stance — never a panic, never a guess).
pub fn resolve_enabled(stored: Option<&str>) -> bool {
    match stored {
        None => true,
        Some("on") => true,
        Some("off") => false,
        Some(other) => {
            tracing::warn!(
                value = other,
                "unknown ui.vibrancy value; native vibrancy degrades to the CSS chrome"
            );
            false
        }
    }
}

/// The policy inputs the decision reads (all gathered before [`decide`]).
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub platform: Platform,
    pub windows_build: Option<u32>,
    pub enabled: bool,
    pub reduced_transparency: bool,
    pub mode: ChromeMode,
}

/// The native effect a decision may apply (platform-neutral for the seam).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeEffect {
    /// Windows Mica; `dark` None follows the system preference (the crate's
    /// own semantics), Some forces the immersive dark mode attribute.
    Mica { dark: Option<bool> },
    /// macOS vibrancy (the Sidebar semantic material — the platform constant
    /// lives in the apply arm, design §4.3).
    MacosVibrancy,
}

/// The policy outcome: apply a native effect, or stay/degrade to css/opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Apply(NativeEffect),
    Css(&'static str),
    Opaque(&'static str),
}

/// The pure policy gate (design §3, Lead D-1/D-2/D-3). Order matters:
/// reduced-transparency outranks the user toggle (the accessibility signal
/// wins), the toggle outranks capability, and the Windows build gate keeps
/// the undocumented 21H2 lane unreachable.
pub fn decide(policy: &Policy) -> Decision {
    if policy.reduced_transparency {
        return Decision::Opaque("reduced-transparency");
    }
    if !policy.enabled {
        return Decision::Css("user-disabled");
    }
    match policy.platform {
        Platform::Other => Decision::Css("unsupported-platform"),
        Platform::Windows => {
            let build = policy.windows_build.unwrap_or(0);
            if build < OFFICIAL_MICA_MIN_BUILD {
                return Decision::Css("windows-build-below-official-mica");
            }
            let dark = match policy.mode {
                ChromeMode::Light => Some(false),
                ChromeMode::Dark => Some(true),
                ChromeMode::System => None,
            };
            Decision::Apply(NativeEffect::Mica { dark })
        }
        Platform::Macos => Decision::Apply(NativeEffect::MacosVibrancy),
    }
}

// ---------------------------------------------------------------------------
// The sink seam (WindowThemeSink pattern)
// ---------------------------------------------------------------------------

/// An apply failure, classified for the retry policy: `NotMainThread` is the
/// one retryable lane (the dispatch sink already runs on main, so it should
/// never surface — the retry is the belt to the suspenders); everything else
/// degrades immediately.
#[derive(Clone, Debug)]
pub enum ApplyError {
    NotMainThread,
    Other(String),
}

fn error_message(error: ApplyError) -> String {
    match error {
        ApplyError::NotMainThread => "not-main-thread".to_owned(),
        ApplyError::Other(message) => message,
    }
}

/// The per-window effect seam: production dispatches to the main thread;
/// tests record decisions and inject scripted failures.
#[async_trait]
pub trait VibrancySink: Send + Sync {
    async fn apply(&self, effect: NativeEffect) -> Result<(), ApplyError>;
    async fn clear(&self) -> Result<(), ApplyError>;
}

/// Maps the crate's error onto the seam's classification.
fn map_vibrancy_error(error: window_vibrancy::Error) -> ApplyError {
    match error {
        window_vibrancy::Error::NotMainThread(_) => ApplyError::NotMainThread,
        other => ApplyError::Other(other.to_string()),
    }
}

/// The direct platform apply — MUST run on the main thread (boot path, and
/// the dispatch sink's closure). The cfg arms keep each platform's lane the
/// only compiled one; the cross-platform variant is a readable error, never
/// a panic (the policy gate never routes it here anyway).
fn apply_native_direct<R: Runtime>(
    window: &WebviewWindow<R>,
    effect: NativeEffect,
) -> Result<(), ApplyError> {
    #[cfg(target_os = "windows")]
    match effect {
        NativeEffect::Mica { dark } => {
            window_vibrancy::apply_mica(window, dark).map_err(map_vibrancy_error)
        }
        NativeEffect::MacosVibrancy => Err(ApplyError::Other(
            "macOS vibrancy is not available on Windows".to_owned(),
        )),
    }
    #[cfg(target_os = "macos")]
    match effect {
        NativeEffect::MacosVibrancy => window_vibrancy::apply_vibrancy(
            window,
            window_vibrancy::NSVisualEffectMaterial::Sidebar,
            None,
            None,
        )
        .map_err(map_vibrancy_error),
        NativeEffect::Mica { .. } => Err(ApplyError::Other(
            "Windows Mica is not available on macOS".to_owned(),
        )),
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (window, effect);
        Err(ApplyError::Other(
            "native vibrancy is not available on this platform".to_owned(),
        ))
    }
}

/// The direct platform clear (main thread). Linux never applied anything, so
/// the clear is a no-op success.
fn clear_native_direct<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), ApplyError> {
    #[cfg(target_os = "windows")]
    {
        window_vibrancy::clear_mica(window).map_err(map_vibrancy_error)
    }
    #[cfg(target_os = "macos")]
    {
        window_vibrancy::clear_vibrancy(window)
            .map(|_| ())
            .map_err(map_vibrancy_error)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = window;
        Ok(())
    }
}

/// The production sink for the IPC path: dispatches to the main thread and
/// awaits the closure's result through a oneshot (the command itself runs on
/// the async runtime, off-main).
struct DispatchSink<R: Runtime> {
    window: WebviewWindow<R>,
}

#[async_trait]
impl<R: Runtime> VibrancySink for DispatchSink<R> {
    async fn apply(&self, effect: NativeEffect) -> Result<(), ApplyError> {
        let window = self.window.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .run_on_main_thread(move || {
                let _ = tx.send(apply_native_direct(&window, effect));
            })
            .map_err(|error| ApplyError::Other(error.to_string()))?;
        rx.await
            .map_err(|error| ApplyError::Other(error.to_string()))?
    }

    async fn clear(&self) -> Result<(), ApplyError> {
        let window = self.window.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.window
            .run_on_main_thread(move || {
                let _ = tx.send(clear_native_direct(&window));
            })
            .map_err(|error| ApplyError::Other(error.to_string()))?;
        rx.await
            .map_err(|error| ApplyError::Other(error.to_string()))?
    }
}

/// D-4: the MAIN window only — the login window keeps its opaque M6 chrome.
fn production_sinks<R: Runtime>(app: &tauri::AppHandle<R>) -> Vec<Box<dyn VibrancySink>> {
    match app.get_webview_window(crate::app::single_instance::MAIN_WINDOW_LABEL) {
        Some(window) => vec![Box::new(DispatchSink { window })],
        None => {
            tracing::warn!("the main window is missing; vibrancy degrades to the CSS chrome");
            Vec::new()
        }
    }
}

async fn clear_sinks(sinks: &[Box<dyn VibrancySink>]) {
    for sink in sinks {
        if let Err(error) = sink.clear().await {
            tracing::warn!(
                error = %error_message(error),
                "clearing the native vibrancy failed; the CSS chrome still paints over it"
            );
        }
    }
}

/// Drives one decision across the sinks and returns the resulting state.
/// Apply failures degrade to css (after a warn + a best-effort clear); a
/// css/opaque decision clears a previously-applied native effect first.
/// Zero sinks + an apply decision is the missing-window lane (css).
pub async fn apply_decision(
    sinks: &[Box<dyn VibrancySink>],
    decision: Decision,
    current: VibrancyKind,
) -> VibrancyStateView {
    match decision {
        Decision::Apply(effect) => {
            if sinks.is_empty() {
                return VibrancyStateView::css("no-window");
            }
            let mut failure: Option<String> = None;
            for sink in sinks {
                let result = match sink.apply(effect).await {
                    Err(ApplyError::NotMainThread) => sink.apply(effect).await,
                    other => other,
                };
                if let Err(error) = result {
                    failure = Some(error_message(error));
                    break;
                }
            }
            match failure {
                None => VibrancyKind::Native.view(None),
                Some(message) => {
                    tracing::warn!(
                        error = %message,
                        "native vibrancy apply failed; degrading to the M6 CSS chrome"
                    );
                    clear_sinks(sinks).await;
                    VibrancyKind::Css.view(Some(format!("apply-failed: {message}")))
                }
            }
        }
        Decision::Css(reason) => {
            if current == VibrancyKind::Native {
                clear_sinks(sinks).await;
            }
            VibrancyKind::Css.view(Some(reason.to_owned()))
        }
        Decision::Opaque(reason) => {
            if current == VibrancyKind::Native {
                clear_sinks(sinks).await;
            }
            VibrancyKind::Opaque.view(Some(reason.to_owned()))
        }
    }
}

// ---------------------------------------------------------------------------
// Settings reads + boot + IPC
// ---------------------------------------------------------------------------

/// Reads the `ui.vibrancy` row; a missing store (the mock runtime) or a read
/// failure keeps the default ON (the theme.ts read-failure stance), warn-
/// logged on the failure lane.
fn read_enabled<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let Some(store) = app.try_state::<SettingsStore>() else {
        return true;
    };
    match store.get_string(VIBRANCY_SETTING_KEY) {
        Ok(stored) => resolve_enabled(stored.as_deref()),
        Err(error) => {
            tracing::warn!(
                %error,
                "could not read ui.vibrancy; keeping the default (native on, capability-gated)"
            );
            true
        }
    }
}

/// The boot mode from the RAW persisted `ui.theme` row — the login builder's
/// lenient resolver (`window_theme::resolve_persisted_theme`), because boot
/// runs before the frontend's resolved-mode sync. Unresolvable rows follow
/// the OS (the same never-block posture).
fn boot_mode<R: Runtime>(app: &tauri::AppHandle<R>) -> ChromeMode {
    let preference =
        crate::ui::window_theme::persisted_preference(app).unwrap_or_else(|| "system".to_owned());
    match crate::ui::window_theme::resolve_persisted_theme(app, &preference) {
        Some(tauri::Theme::Light) => ChromeMode::Light,
        Some(tauri::Theme::Dark) => ChromeMode::Dark,
        _ => ChromeMode::System,
    }
}

/// Boot application point (design §4.2): runs on the MAIN thread in setup,
/// after the startup sequence (the settings store exists) and BEFORE the
/// window is shown — the material is in place before the first paint, the
/// M6 anti-flash contract extended. The frontend's first-frame sync re-applies
/// with the resolved mode + the reduced-transparency signal (idempotent).
pub fn init<R: Runtime>(app: &tauri::AppHandle<R>) {
    let policy = Policy {
        platform: current_platform(),
        windows_build: windows_build(),
        enabled: read_enabled(app),
        // The OS reduced-transparency signal arrives with the frontend's
        // first-frame sync (matchMedia is the reliable channel); boot assumes
        // no reduction and the sync corrects before the first content frame.
        reduced_transparency: false,
        mode: boot_mode(app),
    };
    let view = match decide(&policy) {
        Decision::Apply(effect) => {
            match app.get_webview_window(crate::app::single_instance::MAIN_WINDOW_LABEL) {
                Some(window) => match apply_native_direct(&window, effect) {
                    Ok(()) => VibrancyKind::Native.view(None),
                    Err(error) => {
                        tracing::warn!(
                            error = %error_message(error),
                            "boot vibrancy apply failed; degrading to the M6 CSS chrome"
                        );
                        VibrancyStateView::css("apply-failed: boot")
                    }
                },
                None => {
                    tracing::warn!(
                        "the main window is missing at boot; vibrancy stays on the CSS chrome"
                    );
                    VibrancyStateView::css("no-window")
                }
            }
        }
        Decision::Css(reason) => VibrancyStateView::css(reason),
        Decision::Opaque(reason) => VibrancyKind::Opaque.view(Some(reason.to_owned())),
    };
    tracing::info!(state = view.state, reason = ?view.reason, "vibrancy boot state (M7 T7.3)");
    app.manage(VibrancyState(Mutex::new(view)));
}

/// Stores the new authoritative view and notifies the frontend (warn-only:
/// an emit hiccup never rolls the state back — the sync's return value
/// already carries it).
fn store_and_emit<R: Runtime>(app: &tauri::AppHandle<R>, view: &VibrancyStateView) {
    match app.try_state::<VibrancyState>() {
        Some(state) => {
            *state
                .0
                .lock()
                .expect("the vibrancy state lock is uncontended") = view.clone();
        }
        None => {
            app.manage(VibrancyState(Mutex::new(view.clone())));
        }
    }
    if let Err(error) = app.emit(VIBRANCY_STATE_EVENT, view) {
        tracing::warn!(%error, "the vibrancy state event failed to emit; the sync return still carries it");
    }
}

/// The boot/settings query: the current authoritative state. An uninitialized
/// state (the mock runtime before [`init`]) answers the css default — never
/// an error (the query is a read, not a gate).
#[tauri::command]
pub async fn get_vibrancy_state<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<VibrancyStateView, String> {
    Ok(match app.try_state::<VibrancyState>() {
        Some(state) => state
            .0
            .lock()
            .expect("the vibrancy state lock is uncontended")
            .clone(),
        None => VibrancyStateView::css("uninitialized"),
    })
}

/// The theme-switch/toggle/boot sync (design §4.6): applies the policy with
/// the frontend's resolved mode, its mirrored `ui.vibrancy` preference and
/// the OS reduced-transparency signal, and returns the resulting state for
/// the `html[data-vibrancy]` attribute. The contract mirrors
/// `sync_window_theme`: the frontend passes the resolved values (it owns the
/// row mirror, read at boot), so the toggle applies first and persists
/// warn-only afterwards — no read-after-write race. The mode keeps the
/// STRICT resolved domain; the raw persisted preset rows are the boot
/// resolver's input, not this command's.
#[tauri::command]
pub async fn sync_vibrancy<R: Runtime>(
    app: tauri::AppHandle<R>,
    mode: String,
    enabled: bool,
    reduced_transparency: bool,
) -> Result<VibrancyStateView, String> {
    let chrome = parse_chrome_mode(&mode)?;
    let policy = Policy {
        platform: current_platform(),
        windows_build: windows_build(),
        enabled,
        reduced_transparency,
        mode: chrome,
    };
    let current = match app.try_state::<VibrancyState>() {
        Some(state) => state
            .0
            .lock()
            .expect("the vibrancy state lock is uncontended")
            .kind(),
        None => VibrancyKind::Css,
    };
    let sinks = production_sinks(&app);
    let view = apply_decision(&sinks, decide(&policy), current).await;
    store_and_emit(&app, &view);
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Arc;

    /// A recording sink with scripted apply results (the RecordingSink +
    /// injected-failure pattern of window_theme): each apply pops the next
    /// scripted result (empty queue = success); every call is logged.
    struct RecordingSink {
        calls: Arc<Mutex<Vec<String>>>,
        apply_results: Arc<Mutex<VecDeque<Result<(), ApplyError>>>>,
    }

    impl RecordingSink {
        fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    apply_results: Arc::new(Mutex::new(VecDeque::new())),
                },
                calls,
            )
        }

        fn scripted(results: Vec<Result<(), ApplyError>>) -> (Self, Arc<Mutex<Vec<String>>>) {
            let (sink, calls) = Self::new();
            *sink.apply_results.lock().unwrap() = results.into();
            (sink, calls)
        }
    }

    #[async_trait]
    impl VibrancySink for RecordingSink {
        async fn apply(&self, effect: NativeEffect) -> Result<(), ApplyError> {
            self.calls.lock().unwrap().push(format!("apply:{effect:?}"));
            self.apply_results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(()))
        }

        async fn clear(&self) -> Result<(), ApplyError> {
            self.calls.lock().unwrap().push("clear".to_owned());
            Ok(())
        }
    }

    fn policy(
        platform: Platform,
        build: Option<u32>,
        enabled: bool,
        reduced: bool,
        mode: ChromeMode,
    ) -> Policy {
        Policy {
            platform,
            windows_build: build,
            enabled,
            reduced_transparency: reduced,
            mode,
        }
    }

    /// The policy matrix (design §3 + Lead D-1/D-2/D-3): the official-Mica
    /// build boundary, the excluded 21H2/Win10 lanes, the toggle, the
    /// accessibility override, and the mode→dark mapping.
    #[test]
    fn the_policy_matrix_maps_every_lane_to_its_decision() {
        let table: &[(Policy, Decision)] = &[
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    true,
                    false,
                    ChromeMode::Light,
                ),
                Decision::Apply(NativeEffect::Mica { dark: Some(false) }),
            ),
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    true,
                    false,
                    ChromeMode::Dark,
                ),
                Decision::Apply(NativeEffect::Mica { dark: Some(true) }),
            ),
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    true,
                    false,
                    ChromeMode::System,
                ),
                Decision::Apply(NativeEffect::Mica { dark: None }),
            ),
            // The official-path boundary itself is included.
            (
                policy(
                    Platform::Windows,
                    Some(22523),
                    true,
                    false,
                    ChromeMode::Light,
                ),
                Decision::Apply(NativeEffect::Mica { dark: Some(false) }),
            ),
            // D-2: one build below the gate degrades — the undocumented lane stays unreachable.
            (
                policy(
                    Platform::Windows,
                    Some(22522),
                    true,
                    false,
                    ChromeMode::Light,
                ),
                Decision::Css("windows-build-below-official-mica"),
            ),
            (
                policy(
                    Platform::Windows,
                    Some(22000),
                    true,
                    false,
                    ChromeMode::Dark,
                ),
                Decision::Css("windows-build-below-official-mica"),
            ),
            (
                policy(
                    Platform::Windows,
                    Some(17763),
                    true,
                    false,
                    ChromeMode::Light,
                ),
                Decision::Css("windows-build-below-official-mica"),
            ),
            (
                policy(Platform::Windows, None, true, false, ChromeMode::Light),
                Decision::Css("windows-build-below-official-mica"),
            ),
            (
                policy(Platform::Macos, None, true, false, ChromeMode::Dark),
                Decision::Apply(NativeEffect::MacosVibrancy),
            ),
            (
                policy(Platform::Other, None, true, false, ChromeMode::Light),
                Decision::Css("unsupported-platform"),
            ),
            // D-3: the user toggle off keeps the M6 CSS chrome.
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    false,
                    false,
                    ChromeMode::Light,
                ),
                Decision::Css("user-disabled"),
            ),
            // The accessibility signal outranks everything (design §3 order).
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    true,
                    true,
                    ChromeMode::Light,
                ),
                Decision::Opaque("reduced-transparency"),
            ),
            (
                policy(Platform::Macos, None, true, true, ChromeMode::Dark),
                Decision::Opaque("reduced-transparency"),
            ),
            (
                policy(
                    Platform::Windows,
                    Some(22631),
                    false,
                    true,
                    ChromeMode::Light,
                ),
                Decision::Opaque("reduced-transparency"),
            ),
        ];
        for (input, expected) in table {
            assert_eq!(
                decide(input),
                *expected,
                "the policy {input:?} must decide {expected:?}"
            );
        }
    }

    /// The IPC mode keeps the strict resolved domain (the sync_window_theme
    /// asymmetry pin): raw preset rows and hostile values are readable errors.
    #[test]
    fn the_chrome_mode_domain_is_strict() {
        for (value, expected) in [
            ("light", ChromeMode::Light),
            ("dark", ChromeMode::Dark),
            ("system", ChromeMode::System),
        ] {
            assert_eq!(parse_chrome_mode(value).unwrap(), expected);
        }
        for raw in ["warm", "night", "stream", "custom:sunset", "neon", ""] {
            let error = parse_chrome_mode(raw).expect_err("raw/hostile values are rejected");
            assert!(
                error.contains(raw),
                "the error names the offending value: {error}"
            );
        }
    }

    /// D-3's row mapping: missing defaults on; illegal values degrade off.
    #[test]
    fn the_vibrancy_row_maps_missing_to_on_and_hostile_to_off() {
        assert!(resolve_enabled(None));
        assert!(resolve_enabled(Some("on")));
        assert!(!resolve_enabled(Some("off")));
        assert!(!resolve_enabled(Some("neon")));
        assert!(!resolve_enabled(Some("")));
    }

    #[tokio::test]
    async fn a_successful_apply_lands_native() {
        let (sink, calls) = RecordingSink::new();
        let sinks: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink)];
        let view = apply_decision(
            &sinks,
            Decision::Apply(NativeEffect::Mica { dark: Some(true) }),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view.state, "native");
        assert_eq!(view.reason, None);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_apply_failure_degrades_to_css_and_clears() {
        let (sink, calls) =
            RecordingSink::scripted(vec![Err(ApplyError::Other("DWM refused".to_owned()))]);
        let sinks: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink)];
        let view = apply_decision(
            &sinks,
            Decision::Apply(NativeEffect::Mica { dark: None }),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view.state, "css");
        assert!(view.reason.unwrap().contains("apply-failed"));
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["apply:Mica { dark: None }".to_owned(), "clear".to_owned()]
        );
    }

    #[tokio::test]
    async fn not_main_thread_retries_once_then_succeeds() {
        let (sink, calls) = RecordingSink::scripted(vec![Err(ApplyError::NotMainThread), Ok(())]);
        let sinks: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink)];
        let view = apply_decision(
            &sinks,
            Decision::Apply(NativeEffect::MacosVibrancy),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view.state, "native");
        assert_eq!(
            calls.lock().unwrap().len(),
            2,
            "the retry is exactly one extra apply"
        );
    }

    #[tokio::test]
    async fn not_main_thread_twice_degrades_to_css() {
        let (sink, _calls) = RecordingSink::scripted(vec![
            Err(ApplyError::NotMainThread),
            Err(ApplyError::NotMainThread),
        ]);
        let sinks: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink)];
        let view = apply_decision(
            &sinks,
            Decision::Apply(NativeEffect::MacosVibrancy),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view.state, "css");
    }

    #[tokio::test]
    async fn leaving_native_clears_the_effect_but_staying_css_does_not() {
        let (sink, calls) = RecordingSink::new();
        let sinks: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink)];
        let view =
            apply_decision(&sinks, Decision::Css("user-disabled"), VibrancyKind::Native).await;
        assert_eq!(view.state, "css");
        assert_eq!(*calls.lock().unwrap(), vec!["clear".to_owned()]);

        let (sink2, calls2) = RecordingSink::new();
        let sinks2: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink2)];
        let view2 = apply_decision(
            &sinks2,
            Decision::Css("unsupported-platform"),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view2.state, "css");
        assert!(
            calls2.lock().unwrap().is_empty(),
            "no native effect was applied, nothing to clear"
        );

        let (sink3, calls3) = RecordingSink::new();
        let sinks3: Vec<Box<dyn VibrancySink>> = vec![Box::new(sink3)];
        let view3 = apply_decision(
            &sinks3,
            Decision::Opaque("reduced-transparency"),
            VibrancyKind::Native,
        )
        .await;
        assert_eq!(view3.state, "opaque");
        assert_eq!(*calls3.lock().unwrap(), vec!["clear".to_owned()]);
    }

    #[tokio::test]
    async fn an_apply_decision_without_sinks_is_the_missing_window_lane() {
        let sinks: Vec<Box<dyn VibrancySink>> = Vec::new();
        let view = apply_decision(
            &sinks,
            Decision::Apply(NativeEffect::Mica { dark: None }),
            VibrancyKind::Css,
        )
        .await;
        assert_eq!(view.state, "css");
        assert_eq!(view.reason.as_deref(), Some("no-window"));
    }

    /// The IPC command on the mock runtime (the window_theme paradigm): the
    /// mock app manages no windows, so a supported policy lands the
    /// missing-window css lane — the command shape, the state storage and
    /// the strict domain are what this pins.
    #[tokio::test]
    async fn the_sync_command_stores_the_returned_state() {
        let app = tauri::test::mock_app();
        let view = sync_vibrancy(app.handle().clone(), "light".to_owned(), true, false)
            .await
            .unwrap();
        // The mock runtime has no main window: the apply lane degrades cleanly.
        assert_eq!(view.state, "css");
        let stored = get_vibrancy_state(app.handle().clone()).await.unwrap();
        assert_eq!(stored.state, view.state);
    }

    #[tokio::test]
    async fn the_sync_command_rejects_raw_and_hostile_modes() {
        let app = tauri::test::mock_app();
        for raw in ["warm", "night", "neon", ""] {
            let error = sync_vibrancy(app.handle().clone(), raw.to_owned(), true, false)
                .await
                .expect_err("the strict resolved domain rejects raw/hostile modes");
            assert!(
                error.contains(raw),
                "the error names the offending value: {error}"
            );
        }
    }

    #[tokio::test]
    async fn a_disabled_toggle_keeps_the_css_chrome() {
        let app = tauri::test::mock_app();
        let view = sync_vibrancy(app.handle().clone(), "dark".to_owned(), false, false)
            .await
            .unwrap();
        assert_eq!(view.state, "css");
        assert_eq!(view.reason.as_deref(), Some("user-disabled"));
    }

    #[tokio::test]
    async fn reduced_transparency_outranks_the_toggle_in_the_command() {
        let app = tauri::test::mock_app();
        let view = sync_vibrancy(app.handle().clone(), "light".to_owned(), true, true)
            .await
            .unwrap();
        assert_eq!(view.state, "opaque");
        assert_eq!(view.reason.as_deref(), Some("reduced-transparency"));
    }

    #[tokio::test]
    async fn the_query_answers_the_css_default_before_init() {
        let app = tauri::test::mock_app();
        let view = get_vibrancy_state(app.handle().clone()).await.unwrap();
        assert_eq!(view.state, "css");
        assert_eq!(view.reason.as_deref(), Some("uninitialized"));
    }

    #[test]
    fn boot_init_manages_a_degraded_state_without_a_window() {
        let app = tauri::test::mock_app();
        init(app.handle());
        let state = app.state::<VibrancyState>();
        let view = state.0.lock().unwrap().clone();
        // No main window on the mock runtime: the boot apply lane degrades.
        assert_eq!(view.kind(), VibrancyKind::Css);
    }

    /// The boot row-read lane: a hostile `ui.vibrancy` row degrades the boot
    /// state to the CSS chrome (the corrupted-row stance, never a panic).
    #[test]
    fn boot_init_degrades_a_hostile_vibrancy_row() {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open_in_memory().unwrap());
        let store = app.state::<SettingsStore>();
        store.set_string(VIBRANCY_SETTING_KEY, "neon").unwrap();
        init(app.handle());
        let view = app.state::<VibrancyState>().0.lock().unwrap().clone();
        assert_eq!(view.kind(), VibrancyKind::Css);
        assert_eq!(view.reason.as_deref(), Some("user-disabled"));
    }

    #[test]
    fn the_state_kind_round_trips_through_the_view_string() {
        for kind in [
            VibrancyKind::Native,
            VibrancyKind::Css,
            VibrancyKind::Opaque,
        ] {
            assert_eq!(VibrancyKind::from_str_lossy(kind.as_str()), kind);
        }
        assert_eq!(VibrancyKind::from_str_lossy("hostile"), VibrancyKind::Css);
    }
}
