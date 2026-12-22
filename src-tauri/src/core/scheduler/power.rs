//! The power-state seam (T B2-02 / TSK-10, FR-SC-03's third conjunct):
//! whether the host runs on battery, from one injectable source.
//!
//! # The rule and its landing
//!
//! TSK-10 (domain/task-model.md:152): 「笔记本使用电池供电时暂停闲时
//! 触发（P2，可配置关闭此保护）」— the trigger face is the **idle**
//! trigger's fire gate (not a global pause, not a concurrency step; the
//! design §2.5 E1 ruling), the judgment source is the power state
//! (AC ↔ battery) alone, and the protection is configurable-off with the
//! **default on** (the rule makes the protection the norm, the off switch
//! the exemption).
//!
//! The landing is a **predicate composition** (the design's E1 + F1): the
//! app wiring wraps the idle judge in [`BatteryAwareIdle`], whose
//! `is_idle()` is the judge's verdict AND NOT (on-battery while the
//! protection is enabled). The scheduler's single idle-judgment point
//! (`mod.rs`'s `self.idle.is_idle()` on the idle branch) stays unchanged —
//! the wrapper is transparent to it; TSK-09's structural guarantee rides
//! along untouched (the predicate gates *starts* only, the scheduler
//! never aborts a started run: an idle run that started on AC keeps
//! running when the host flips to battery).
//!
//! # The source (the design's D2 ruling)
//!
//! **Windows: `GetSystemPowerStatus` (kernel32), raw FFI** — the same
//! zero-dependency discipline `idle.rs`'s `GetLastInputInfo` carries
//! (sysinfo 0.32.1 has no battery API — probed and falsified in the
//! design's D1 column; a third-party crate would ride the dependency
//! ladder). The read is synchronous and cheap (one kernel structure per
//! judgment — the `IdlePredicate` contract), never a sampling stack.
//!
//! **The conservative-but-inverse direction** (the design's §2.4 note):
//! an unreadable signal answers **not on battery** (never suppress). This
//! is deliberately the opposite of the idle input's `None → not idle`
//! (宁可少做后台事) because TSK-10 is a *protective exemption*: a
//! placeholder (non-Windows, no battery, a failed read) that suppressed
//! idle triggers would introduce a new silent standstill the rule never
//! asked for — keeping the status-quo baseline is the conservative
//! choice here. A failed read logs **once** (a warn flag, never a per-tick
//! spam); a machine with no battery (`BatteryFlag = NO_BATTERY`, a
//! desktop) reads AC — the protection never bites there.
//!
//! # The live enable bit (TSK-10 可配置关闭)
//!
//! [`BatteryAwareIdle`] reads its `enabled` bit through a shared
//! `Arc<AtomicBool>` — assembled from the persisted
//! `download.battery_idle_protection` row (default `"1"`), flipped live by
//! the settings command (persist-then-flip). Never a per-tick SQLite read
//! (the predicate contract is a cheap synchronous read) and never a
//! restart (the flag is shared with the wrapper, not re-read at assembly
//! only).
//!
//! # Orthogonality (the design's F1)
//!
//! TSK-13 (the load-shrink gate) is *concurrency governance*; TSK-10 is
//! *trigger governance* — different layers, different code homes, the one
//! shared principle being "never interrupt an in-flight run".

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::IdlePredicate;
use crate::storage::settings::SettingsStore;

// ---------------------------------------------------------------------------
// The injectable source (the seam — the design's §3.1)
// ---------------------------------------------------------------------------

/// Whether the host currently runs on battery, as an injectable source.
///
/// The read is synchronous and cheap (the `IdlePredicate` contract: the
/// scheduler's idle branch consults it on its evaluation path — one
/// kernel structure read on Windows, a constant on the placeholder), and
/// the conservative direction for an unreadable answer is **not on
/// battery** (never suppress — see the module docs' direction note).
pub trait PowerStateSource: Send + Sync {
    /// Whether the host runs on battery power right now.
    fn on_battery(&self) -> bool;
}

// ---------------------------------------------------------------------------
// The production source (Windows FFI + the non-Windows placeholder)
// ---------------------------------------------------------------------------

/// The settings key the protection's enable bit persists under (TSK-10
/// 可配置关闭): `"1"` = protected (the rule's default and norm), `"0"` =
/// the exemption (on battery, the idle triggers keep firing); the key
/// rides the `download.*` namespace the concurrency and pause rows do,
/// written through the typed `set_setting_bool` face.
pub const BATTERY_IDLE_PROTECTION_SETTING_KEY: &str = "download.battery_idle_protection";

/// Reads the persisted protection row (TSK-10 可配置关闭): a missing key
/// answers `None` (the caller applies the documented default **on**); a
/// stored `"1"`/`"0"` round-trips; an unreadable or corrupted row also
/// answers `None` — the same tolerance every persisted-settings reader
/// here applies, with the same failure direction: the rule's default
/// (protection on).
pub fn persisted_battery_protection(store: &SettingsStore) -> Option<bool> {
    store.get_bool(BATTERY_IDLE_PROTECTION_SETTING_KEY).ok()?
}

/// The production [`PowerStateSource`] for this build: [`WinPowerSource`]
/// on Windows, the never-suppressing placeholder elsewhere (the design's
/// §2.4 non-Windows ruling — the same generation the idle input
/// placeholder is, pending a cross-platform ruling).
///
/// T 6.3 (FR-MD-03): "elsewhere" includes the mobile shells — the phase
/// ruling keeps the 不抑制 caliber on mobile verbatim (an idle trigger's
/// fire gate reads the same never-suppress answer under
/// `cfg(not(windows))`; no mobile battery branch exists anywhere in this
/// module, the selector's target tables carry the difference). The
/// placeholder compiles under `cfg(any(not(windows), test))` so its
/// never-suppress contract is pinned by a host-runnable test (see
/// `the_placeholder_never_suppresses`), not only by the cross-target
/// build.
pub fn system_power_source() -> Arc<dyn PowerStateSource> {
    #[cfg(windows)]
    {
        Arc::new(WinPowerSource::default())
    }
    #[cfg(not(windows))]
    {
        Arc::new(PlaceholderPowerSource)
    }
}

/// The Windows power reader: `GetSystemPowerStatus` (kernel32), the
/// `GetLastInputInfo` discipline (a cfg'd FFI module holding the extern
/// declaration and the ABI struct, `idle.rs`'s own shape).
///
/// `on_battery()` is the direct reading of 「使用电池供电」: the AC line
/// is offline (`ACLineStatus == 0`). An online line, an unknown status
/// (`255`), a machine with no battery (`BatteryFlag = NO_BATTERY` — a
/// desktop, where the protection never bites), and a failed call all
/// answer **not on battery** (the module docs' never-suppress direction);
/// the failed call logs once per process.
#[cfg(windows)]
pub struct WinPowerSource {
    /// Whether the failed-read warning already landed (once per process,
    /// never a per-read spam — the judgment runs on the scheduler's
    /// evaluation cadence).
    read_failed_logged: AtomicBool,
}

#[cfg(windows)]
impl Default for WinPowerSource {
    fn default() -> Self {
        Self {
            read_failed_logged: AtomicBool::new(false),
        }
    }
}

/// The Windows kernel half: the FFI declaration, the ABI struct, and the
/// free read the outer type consults (`idle.rs`'s `windows_input`
/// caliber).
#[cfg(windows)]
mod windows_power {
    /// The `SYSTEM_POWER_STATUS` ABI shape (winbase.h) — the three fields
    /// the judgment reads plus the ABI-complete tail (the reserved byte
    /// and the two lifetime fields the documented struct carries).
    #[repr(C)]
    #[derive(Debug, Default)]
    struct SystemPowerStatus {
        /// 0 = offline (battery), 1 = online (AC), 255 = unknown.
        ac_line_status: u8,
        /// Bit flags: 1 high, 2 low, 4 critical, 8 charging, 128 no system
        /// battery, 255 unknown.
        battery_flag: u8,
        /// 0–100, 255 = unknown.
        battery_life_percent: u8,
        reserved1: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }

    /// One raw read: whether the AC line is offline (`None` when the call
    /// itself fails — the caller's never-suppress lane). The struct is
    /// ABI-complete; only `ac_line_status` decides (the judgment's single
    /// input), the rest is documentation the shape must carry.
    pub fn ac_line_offline() -> Option<bool> {
        let mut status = SystemPowerStatus::default();
        // SAFETY: the pointer is valid for the call's duration and the
        // struct is the documented ABI shape; the return value is checked.
        let ok = unsafe { GetSystemPowerStatus(&mut status) };
        if ok == 0 {
            return None;
        }
        Some(status.ac_line_status == 0)
    }
}

#[cfg(windows)]
impl PowerStateSource for WinPowerSource {
    fn on_battery(&self) -> bool {
        match windows_power::ac_line_offline() {
            Some(offline) => offline,
            None => {
                if !self.read_failed_logged.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "GetSystemPowerStatus failed; the battery protection reads not-on-battery (never suppress)"
                    );
                }
                false
            }
        }
    }
}

/// The non-Windows placeholder (the design's §2.4/§7-4 ruling): no power
/// visibility, so the answer is never "on battery" — the idle triggers
/// keep their baseline behavior (the protection does not introduce a new
/// silent standstill on platforms it cannot judge), the same generation
/// the idle input placeholder is (a documented stand-in, not a
/// cross-platform promise).
/// The placeholder compiles wherever the selector can reach it — every
/// non-Windows target (the mobile shells included) and the test builds
/// of any host (T 6.3: the host-runnable pin of the mobile caliber; a
/// Windows release build excludes it, where it would be dead code).
#[cfg(any(not(windows), test))]
pub struct PlaceholderPowerSource;

#[cfg(any(not(windows), test))]
impl PowerStateSource for PlaceholderPowerSource {
    fn on_battery(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// The test source (the suites' scripted power state)
// ---------------------------------------------------------------------------

/// A settable [`PowerStateSource`] for the suites: the battery state the
/// test flips from the outside (the seam's scripted half, exactly the
/// caliber `ScriptedSource` gives the idle judge).
pub struct FakePowerSource {
    on_battery: AtomicBool,
}

impl FakePowerSource {
    /// A source answering `on_battery` until flipped.
    pub fn new(on_battery: bool) -> Arc<Self> {
        Arc::new(Self {
            on_battery: AtomicBool::new(on_battery),
        })
    }

    /// Flips the scripted answer (an AC ↔ battery transition).
    pub fn set(&self, on_battery: bool) {
        self.on_battery.store(on_battery, Ordering::Release);
    }
}

impl PowerStateSource for FakePowerSource {
    fn on_battery(&self) -> bool {
        self.on_battery.load(Ordering::Acquire)
    }
}

// ---------------------------------------------------------------------------
// The battery-aware idle predicate (the composition the wiring installs)
// ---------------------------------------------------------------------------

/// The TSK-10 wrapper the app wiring installs around the idle judge: the
/// judge's verdict AND NOT (on-battery while the protection is enabled) —
/// the idle gate's third conjunct (TSK-08's judgment + TSK-09's
/// gates-starts-only + TSK-10's power veto), transparent to the
/// scheduler's single `is_idle()` read.
///
/// TSK-09's structural guarantee rides along: the predicate gates
/// *starts* only — an idle run that already started on AC keeps running
/// when the host flips to battery (the scheduler never aborts a started
/// run; the suites pin it).
pub struct BatteryAwareIdle {
    /// The wrapped judge (TSK-08's real sampler in the live app).
    inner: Arc<dyn IdlePredicate>,
    /// The power judgment (the injectable seam — the production wiring
    /// installs [`system_power_source`]'s answer).
    power: Arc<dyn PowerStateSource>,
    /// The live enable bit (TSK-10 可配置关闭): shared with the settings
    /// command's flip, never re-read from SQLite per judgment.
    enabled: Arc<AtomicBool>,
}

impl BatteryAwareIdle {
    /// Assembles the wrapper over the judge, the power source, and the
    /// shared enable bit.
    pub fn new(
        inner: Arc<dyn IdlePredicate>,
        power: Arc<dyn PowerStateSource>,
        enabled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            power,
            enabled,
        }
    }
}

impl IdlePredicate for BatteryAwareIdle {
    fn is_idle(&self) -> bool {
        self.inner.is_idle() && !(self.power.on_battery() && self.enabled.load(Ordering::Acquire))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A scriptable inner predicate (the judge's stand-in for the truth
    /// table — the judge itself is `idle.rs`'s suite).
    struct FakeIdle(AtomicBool);

    impl FakeIdle {
        fn new(idle: bool) -> Arc<Self> {
            Arc::new(Self(AtomicBool::new(idle)))
        }

        fn set(&self, idle: bool) {
            self.0.store(idle, Ordering::Release);
        }
    }

    impl IdlePredicate for FakeIdle {
        fn is_idle(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
    }

    /// TSK-10's full truth table: {inner idle × on battery × enabled} —
    /// the idle gate fires only when the judge says idle AND the battery
    /// veto does not apply (on battery only while the protection is
    /// enabled); an inner not-idle is idle under no battery state (the
    /// wrapper never widens the judge).
    #[test]
    fn battery_aware_idle_truth_table() {
        for inner_idle in [false, true] {
            for on_battery in [false, true] {
                for enabled in [false, true] {
                    let inner = FakeIdle::new(inner_idle);
                    let power = FakePowerSource::new(on_battery);
                    let enabled_flag = Arc::new(AtomicBool::new(enabled));
                    let aware = BatteryAwareIdle::new(
                        inner.clone(),
                        power.clone(),
                        Arc::clone(&enabled_flag),
                    );
                    let veto_applies = on_battery && enabled;
                    assert_eq!(
                        aware.is_idle(),
                        inner_idle && !veto_applies,
                        "idle({inner_idle}) × battery({on_battery}) × enabled({enabled})"
                    );

                    // The live flip: flipping the enable bit (the settings
                    // command's lane) takes effect on the next judgment —
                    // no restart, no re-assembly.
                    enabled_flag.store(!enabled, Ordering::Release);
                    let veto_applies = on_battery && !enabled;
                    assert_eq!(
                        aware.is_idle(),
                        inner_idle && !veto_applies,
                        "the live enable flip applies at once (battery {on_battery})"
                    );
                    enabled_flag.store(enabled, Ordering::Release);

                    // The power flip: AC ↔ battery moves the veto on the
                    // next judgment (the ≤2s decision-chain latency the
                    // idle flip carries in the live app).
                    power.set(!on_battery);
                    let veto_applies = !on_battery && enabled;
                    assert_eq!(
                        aware.is_idle(),
                        inner_idle && !veto_applies,
                        "the AC↔battery flip applies at once (enabled {enabled})"
                    );
                }
            }
        }
    }

    /// The judge keeps its word through the wrapper: an inner not-idle
    /// is not idle under every battery/enable combination, and an
    /// idle+AC verdict passes through unchanged (the composition is a
    /// conjunct, never a new judge).
    #[test]
    fn the_wrapper_never_widens_the_judge() {
        let inner = FakeIdle::new(false);
        let aware = BatteryAwareIdle::new(
            inner.clone(),
            FakePowerSource::new(true),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(!aware.is_idle());
        inner.set(true);
        assert!(aware.is_idle(), "idle + battery + protection off → idle");

        let inner = FakeIdle::new(true);
        let aware = BatteryAwareIdle::new(
            inner,
            FakePowerSource::new(false),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(
            aware.is_idle(),
            "idle + AC + protection on → idle (the baseline)"
        );
    }

    /// The persisted reader's tolerance table: missing → None (the
    /// caller's default **on**); `"1"`/`"0"` round-trip; a corrupted row
    /// falls back to None — the same tolerance the pause and limit
    /// readers apply, with the rule's own failure direction (protection
    /// on).
    #[test]
    fn persisted_battery_protection_tolerates_missing_and_bad_rows() {
        let store = SettingsStore::open_in_memory().expect("in-memory settings");
        assert_eq!(
            persisted_battery_protection(&store),
            None,
            "fresh store → the default (protection on)"
        );

        store
            .set_bool(BATTERY_IDLE_PROTECTION_SETTING_KEY, true)
            .expect("store the protection");
        assert_eq!(persisted_battery_protection(&store), Some(true));
        store
            .set_bool(BATTERY_IDLE_PROTECTION_SETTING_KEY, false)
            .expect("store the exemption");
        assert_eq!(persisted_battery_protection(&store), Some(false));

        store
            .set_string(BATTERY_IDLE_PROTECTION_SETTING_KEY, "maybe")
            .expect("store a corrupted row");
        assert_eq!(
            persisted_battery_protection(&store),
            None,
            "a damaged row means the default (protection on)"
        );
    }

    /// The production source's real-call smoke on this machine (the
    /// `GetLastInputInfo succeeds on Windows` caliber): the AC-powered
    /// gate machine answers **not on battery** — the desktop's AC path is
    /// the offline-verifiable face the design's §验证环境 names. (A
    /// battery-powered machine would legitimately answer `true`; the
    /// gate machine this suite runs on is AC-powered.)
    #[test]
    #[cfg(windows)]
    fn win_power_source_succeeds_on_the_ac_gate_machine() {
        let source = system_power_source();
        assert!(
            !source.on_battery(),
            "the AC-powered gate machine reads not-on-battery (ACLineStatus=1, the design's AC smoke)"
        );
    }

    /// The non-Windows (mobile included) placeholder: no power
    /// visibility, so never "on battery" (不抑制 — the baseline idle
    /// behavior stands). T 6.3 (FR-MD-03): the placeholder type compiles
    /// in test builds on every host, so this pin runs where the suite
    /// runs — the selector's own Windows arm stays `WinPowerSource`
    /// (pinned by the AC gate-machine smoke below), and the mobile
    /// arm's compile is the cross-target build's evidence.
    #[test]
    fn the_placeholder_never_suppresses() {
        let source = PlaceholderPowerSource;
        assert!(
            !source.on_battery(),
            "the placeholder never suppresses (the mobile 不抑制 caliber)"
        );
    }

    /// The wrapper reads the inner verdict per judgment (never a cache of
    /// its own): a fresh inner flip applies on the very next `is_idle()`
    /// read — the ≤2s decision-chain latency the idle flip carries in
    /// the live app, bounded here by the wrapper's zero caching.
    #[test]
    fn the_wrapper_reads_the_inner_verdict_per_judgment() {
        let inner = FakeIdle::new(false);
        let aware = BatteryAwareIdle::new(
            inner.clone(),
            FakePowerSource::new(false),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(!aware.is_idle());
        inner.set(true);
        assert!(aware.is_idle(), "the fresh inner verdict applies at once");
    }
}
