//! The autostart switch (T 4.4 / FR-SH-07): the settings-page toggle that
//! owns the OS login-item registration.
//!
//! The plugin ([`tauri_plugin_autostart`], wired in `app/mod.rs`) is
//! registered for its **Rust-side API only** — the app's own IPC commands
//! (`ui/autostart.rs`) wrap its manager, so the frontend never calls the
//! plugin's commands and no capability grants them (the notification and
//! clipboard plugins' precedent).
//!
//! ## The consistency contract (FR-SH-07-A1's 注册状态持久化)
//!
//! The switch's stored row (`autostart.enabled`, default **off**) and the
//! OS registration can only move **together**, and only in one order:
//!
//! 1. the registration change runs first ([`AutostartRegistration::enable`]
//!    / `disable`);
//! 2. only when it landed does the row land ([`SettingsStore::set_bool`]).
//!
//! A failed registration therefore leaves the row untouched — the stored
//! value can never claim "on" while the OS entry does not exist, and never
//! claim "off" while a registration does. The read side ([`read_autostart_switch`])
//! answers the row like every other settings switch (the real registry
//! truth-value is the L3 manual check, per the phase's test strategy —
//! the command layer's lockstep is what this module's tests pin).
//!
//! ## The silent-tray launch (FR-SH-07's 自启后静默进托盘)
//!
//! The plugin is initialized with the [`AUTOSTART_ARG`] argument, so the
//! OS login entry launches `lumicatch.exe --lumicatch-autostart`.
//! [`launched_from_autostart`] recognizes that argument, and `app/mod.rs`
//! keeps the main window hidden for that launch (the window is created
//! invisible in `tauri.conf.json` and shown in the setup callback
//! unless this predicate says the launch came from autostart) — a boot
//! launch stays in the tray, a double-click launch shows the window.
//!
//! ## The seam
//!
//! [`AutostartRegistration`] exists so the lockstep logic is testable
//! offline: the production implementation is the plugin's manager (real
//! registry / LaunchAgent / autostart file), and the tests drive a
//! recording fake. Concurrency note (cross-review advice): the
//! enable-then-set_bool pair is not serialized across concurrent IPC
//! calls — two simultaneous toggles could interleave registration
//! actions and row writes. The settings page renders one switch, so the
//! UI lane cannot produce concurrent toggles; if a programmatic caller
//! ever appears, serialize per-key at that point. The OS truth-value assertions (HKCU
//! `...\CurrentVersion\Run\LumiCatch` carrying the exe path with the
//! argument) are the L3 manual lane.

use crate::storage::settings::SettingsStore;

/// Settings key holding whether autostart is on (`"1"`/`"0"`).
///
/// FR-SH-07 names the switch but not its default; the phase pins it
/// (**默认关**) — a fresh install never registers itself with the OS until
/// the user asks.
pub const AUTOSTART_ENABLED_KEY: &str = "autostart.enabled";

/// The argument the OS login entry passes to the executable
/// (`--lumicatch-autostart`) — the silent-tray launch's marker: a boot
/// launch with this argument keeps the main window hidden (the tray is
/// the resident surface, FR-SH-02 静默驻留); every other launch shows it.
pub const AUTOSTART_ARG: &str = "--lumicatch-autostart";

/// The OS registration the switch drives (the seam over
/// `tauri_plugin_autostart::AutoLaunchManager`).
///
/// Errors are plain readable strings — the command layer's shape (the
/// user-facing message is the `Display` text, never a raw code).
pub trait AutostartRegistration {
    /// Registers the login entry.
    fn enable(&self) -> Result<(), String>;
    /// Removes the login entry.
    fn disable(&self) -> Result<(), String>;
}

// T 6.2 (FR-MD-02-A3): the plugin's manager exists on desktop only
// (tauri-plugin-autostart is empty on android/ios and sits under the
// desktop target table); the trait above and the switch logic below stay
// cross-platform so the stored switch keeps reading the same everywhere.
#[cfg(desktop)]
impl AutostartRegistration for tauri_plugin_autostart::AutoLaunchManager {
    fn enable(&self) -> Result<(), String> {
        Self::enable(self).map_err(|error| error.to_string())
    }
    fn disable(&self) -> Result<(), String> {
        Self::disable(self).map_err(|error| error.to_string())
    }
}

/// Applies the switch — the consistency contract's whole write lane.
///
/// The registration moves first; the row lands only when the
/// registration change succeeded, so the two can never disagree. A
/// registration failure returns the readable error with the row
/// untouched (the settings page reverts the control and reports the
/// failure — the "no fake switch" rule, enforced here at the data seam).
pub fn apply_autostart_switch(
    registration: &dyn AutostartRegistration,
    store: &SettingsStore,
    value: bool,
) -> Result<(), String> {
    if value {
        registration.enable()?;
    } else {
        registration.disable()?;
    }
    store
        .set_bool(AUTOSTART_ENABLED_KEY, value)
        .map_err(|error| format!("failed to persist the autostart switch: {error}"))
}

/// Reads the switch as the value in effect — the row, defaulting to
/// **off** (FR-SH-07's 默认关).
///
/// An unreadable or drifted row (not a boolean) also reads as off — the
/// strict stance the clipboard and notification switches share: a state
/// that lost its value renders as off, never as a half-initialized
/// control.
pub fn read_autostart_switch(store: &SettingsStore) -> bool {
    match store.get_bool(AUTOSTART_ENABLED_KEY) {
        Ok(Some(stored)) => stored,
        _ => false,
    }
}

/// Whether this launch came from the OS login entry — the silent-tray
/// predicate over the process arguments.
pub fn launched_from_autostart<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|arg| arg.as_ref() == AUTOSTART_ARG)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recording fake the lockstep tests drive: the action log plus
    /// a configurable failure.
    struct FakeRegistration {
        actions: std::sync::Mutex<Vec<&'static str>>,
        fail_enable: bool,
    }

    impl FakeRegistration {
        fn recording() -> Self {
            Self {
                actions: std::sync::Mutex::new(Vec::new()),
                fail_enable: false,
            }
        }
        fn failing_enable() -> Self {
            Self {
                actions: std::sync::Mutex::new(Vec::new()),
                fail_enable: true,
            }
        }
        fn actions(&self) -> Vec<String> {
            self.actions
                .lock()
                .expect("the action log locks")
                .iter()
                .map(|action| action.to_string())
                .collect()
        }
    }

    impl AutostartRegistration for FakeRegistration {
        fn enable(&self) -> Result<(), String> {
            self.actions
                .lock()
                .expect("the action log locks")
                .push("enable");
            if self.fail_enable {
                Err("the OS refused the login entry".to_string())
            } else {
                Ok(())
            }
        }
        fn disable(&self) -> Result<(), String> {
            self.actions
                .lock()
                .expect("the action log locks")
                .push("disable");
            Ok(())
        }
    }

    /// A fresh in-memory settings store (the settings row is the only
    /// state the lockstep tests need — no file, no reopen assertions).
    fn store() -> SettingsStore {
        SettingsStore::open_in_memory().expect("the in-memory store opens")
    }

    #[test]
    fn enabling_moves_the_registration_then_the_row_in_lockstep() {
        let store = store();
        let registration = FakeRegistration::recording();
        apply_autostart_switch(&registration, &store, true).expect("the switch lands");
        // FR-SH-07-A1: 开关切换 → 自启注册状态持久化 — the registration
        // action ran, and the row carries the same value.
        assert_eq!(registration.actions(), vec!["enable".to_string()]);
        assert_eq!(
            store
                .get_bool(AUTOSTART_ENABLED_KEY)
                .expect("the row reads"),
            Some(true)
        );
    }

    #[test]
    fn disabling_removes_the_registration_and_the_row_together() {
        let store = store();
        let registration = FakeRegistration::recording();
        apply_autostart_switch(&registration, &store, true).expect("the on switch lands");
        apply_autostart_switch(&registration, &store, false).expect("the off switch lands");
        assert_eq!(
            registration.actions(),
            vec!["enable".to_string(), "disable".to_string()]
        );
        assert_eq!(
            store
                .get_bool(AUTOSTART_ENABLED_KEY)
                .expect("the row reads"),
            Some(false)
        );
    }

    #[test]
    fn a_failed_registration_leaves_the_row_untouched() {
        // The consistency contract's failure half: a refused registration
        // answers its readable error, and the stored row never claims a
        // state the OS does not have.
        let store = store();
        store
            .set_bool(AUTOSTART_ENABLED_KEY, false)
            .expect("the row lands");
        let registration = FakeRegistration::failing_enable();
        let error = apply_autostart_switch(&registration, &store, true)
            .expect_err("the refused registration fails the switch");
        assert!(
            error.contains("the OS refused the login entry"),
            "the error is the registration's own: {error}"
        );
        assert_eq!(
            store
                .get_bool(AUTOSTART_ENABLED_KEY)
                .expect("the row reads"),
            Some(false),
            "the row keeps the value that is really in effect"
        );
    }

    #[test]
    fn the_row_defaults_to_off_and_drift_reads_as_off() {
        let store = store();
        assert!(!read_autostart_switch(&store), "an unset row reads off");
        store
            .set_string(AUTOSTART_ENABLED_KEY, "drifted")
            .expect("the drifted row lands");
        assert!(
            !read_autostart_switch(&store),
            "a non-boolean row reads off, never half-initialized"
        );
    }

    #[test]
    fn a_boot_launch_is_recognized_by_the_autostart_argument() {
        // The silent-tray predicate: the OS login entry passes the
        // argument, and only that argument counts.
        assert!(launched_from_autostart([
            "C:\\Apps\\lumicatch.exe",
            AUTOSTART_ARG
        ]));
        assert!(!launched_from_autostart(["C:\\Apps\\lumicatch.exe"]));
        assert!(!launched_from_autostart([
            "C:\\Apps\\lumicatch.exe",
            "--unrelated"
        ]));
        assert!(!launched_from_autostart(Vec::<String>::new()));
    }

    /// The frontend's settings model — the TS twin of the key, read as
    /// text so a renamed key on either side fails this pin instead of
    /// silently disconnecting the switch from the engine row (the
    /// clipboard-listen key's precedent). Path anchor: moving
    /// `src/settings.ts` without updating this include fails the build.
    const TS_SETTINGS_MODEL: &str = include_str!("../../../src/settings.ts");

    #[test]
    fn frontend_setting_keys_match_the_engine_constants() {
        assert!(
            TS_SETTINGS_MODEL.contains(&format!("\"{AUTOSTART_ENABLED_KEY}\"")),
            "the frontend model must spell the engine key `{AUTOSTART_ENABLED_KEY}` verbatim"
        );
    }
}
