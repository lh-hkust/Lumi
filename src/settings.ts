import { invoke } from "@tauri-apps/api/core";

/**
 * Settings-page model (T 0.8 / FR-SH-11): typed bindings over the settings
 * IPC for the numeric setting and the read-only log directory.
 *
 * Mirrors the module-per-concern pattern of `src/i18n.ts` and
 * `src/theme.ts`: the settings page imports typed functions and domain
 * constants, never raw `invoke` calls or stringly-typed keys.
 */

/** Settings-table key for the log retention window (logging.rs contract). */
export const LOG_RETENTION_DAYS_KEY = "log.retention_days";

/**
 * Display fallback when no value is stored. Mirrors the Rust-side default
 * (`DEFAULT_RETENTION_DAYS` in `app/logging.rs`, currently 30) — the Rust
 * value stays authoritative for the cleanup sweep; this constant only
 * keeps the UI's empty-state honest next to it.
 */
export const DEFAULT_LOG_RETENTION_DAYS = 30;

/** Inclusive lower bound of the retention window (UI validation). */
export const LOG_RETENTION_DAYS_MIN = 1;

/** Inclusive upper bound of the retention window (UI validation). */
export const LOG_RETENTION_DAYS_MAX = 365;

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** The retention window contract: an integer within the inclusive bounds. */
export function isValidLogRetentionDays(value: number): boolean {
  return (
    Number.isInteger(value) && value >= LOG_RETENTION_DAYS_MIN && value <= LOG_RETENTION_DAYS_MAX
  );
}

/**
 * Reads the persisted retention days.
 *
 * Falls back to {@link DEFAULT_LOG_RETENTION_DAYS} when the key is unset,
 * unreachable (plain browser preview), or unreadable (corrupted text —
 * the typed command rejects it loudly). An out-of-range stored value is
 * returned as-is: the Rust consumer tolerates it, and the UI validation
 * flags it for the user to fix rather than silently masking it.
 */
export async function getLogRetentionDays(): Promise<number> {
  if (!hasTauriBridge()) return DEFAULT_LOG_RETENTION_DAYS;
  try {
    const stored = await invoke<number | null>("get_setting_i64", {
      key: LOG_RETENTION_DAYS_KEY,
    });
    return typeof stored === "number" ? stored : DEFAULT_LOG_RETENTION_DAYS;
  } catch (error) {
    console.warn(
      "settings: could not read the persisted log retention days, keeping the default",
      error,
    );
    return DEFAULT_LOG_RETENTION_DAYS;
  }
}

/**
 * Persists the retention days (typed write; values cross IPC as numbers).
 *
 * Follows the setLanguage/setTheme policy: a persistence failure is
 * warned about, never thrown into the UI; the read-back after saving is
 * what makes a failed write visible (the field reverts to the old value).
 */
export async function setLogRetentionDays(days: number): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting_i64", { key: LOG_RETENTION_DAYS_KEY, value: days });
  } catch (error) {
    console.warn("settings: could not persist the log retention days", error);
  }
}

/**
 * The logs directory as display text, or `null` when it cannot be
 * resolved (browser preview, or the data-dir resolution failure the
 * command itself reports). Read-only display — customizing the directory
 * is out of scope for this phase.
 */
export async function getLogDirectory(): Promise<string | null> {
  if (!hasTauriBridge()) return null;
  try {
    return await invoke<string | null>("get_log_directory");
  } catch (error) {
    console.warn("settings: could not read the log directory", error);
    return null;
  }
}

// ---------------------------------------------------------------------------
// The run-concurrency gate (T U.15, TSK-05)
// ---------------------------------------------------------------------------

/**
 * Settings-table key the gate's limit persists under (the Rust
 * `throttle::CONCURRENCY_SETTING_KEY`; the dedicated commands below
 * address it, the key is exported for tests and diagnostics).
 */
export const CONCURRENCY_SETTING_KEY = "download.concurrency";

/** The gate's default (TSK-05: a semaphore of 3). */
export const DEFAULT_CONCURRENCY = 3;

/** Inclusive bounds of the gate (TSK-05: 1 through 8) — the engine's own range. */
export const CONCURRENCY_MIN = 1;
export const CONCURRENCY_MAX = 8;

/** The legal limits, ascending — the select's options. */
export const CONCURRENCY_OPTIONS: readonly number[] = Array.from(
  { length: CONCURRENCY_MAX - CONCURRENCY_MIN + 1 },
  (_, index) => CONCURRENCY_MIN + index,
);

/** True when the value is a legal gate limit. */
export function isValidConcurrency(value: number): boolean {
  return Number.isInteger(value) && value >= CONCURRENCY_MIN && value <= CONCURRENCY_MAX;
}

/**
 * Reads the limit the engine is running with right now (the persisted
 * value, applied at startup and kept in step by every change). Falls back
 * to {@link DEFAULT_CONCURRENCY} without the bridge or when the answer is
 * unusable — the engine itself never runs an out-of-range limit.
 */
export async function getConcurrencyLimit(): Promise<number> {
  if (!hasTauriBridge()) return DEFAULT_CONCURRENCY;
  try {
    const limit = await invoke<number | null>("get_concurrency_limit");
    return typeof limit === "number" && isValidConcurrency(limit) ? limit : DEFAULT_CONCURRENCY;
  } catch (error) {
    console.warn("settings: could not read the concurrency limit, keeping the default", error);
    return DEFAULT_CONCURRENCY;
  }
}

/**
 * Moves the run-concurrency limit: persists it, then resizes the engine's
 * live gate (in-flight runs are never interrupted).
 *
 * Rejects with the command's readable error when the engine refuses the
 * value or the write does not land — the download section reverts the
 * select and reports the failure, instead of showing a limit that is not
 * in effect.
 */
export async function setConcurrencyLimit(value: number): Promise<void> {
  await invoke("set_concurrency_limit", { value });
}

// ---------------------------------------------------------------------------
// The window-close behavior (T U.15, FR-SH-02)
// ---------------------------------------------------------------------------

/**
 * Settings-table key holding the close behavior — read by the shell at
 * every window close (`app::tray`), so a plain write takes effect without
 * a restart.
 */
export const CLOSE_BEHAVIOR_KEY = "shell.close_behavior";

/** What closing the main window does: hide it to the tray, or exit. */
export type CloseBehavior = "hide" | "exit";

/** The recognized values (the shell's own spelling). */
export const CLOSE_BEHAVIOR_VALUES = ["hide", "exit"] as const;

/** The documented default: closing hides to the tray (FR-SH-02). */
export const DEFAULT_CLOSE_BEHAVIOR: CloseBehavior = "hide";

export function isCloseBehavior(value: unknown): value is CloseBehavior {
  return typeof value === "string" && (CLOSE_BEHAVIOR_VALUES as readonly string[]).includes(value);
}

/**
 * Mirrors the shell's close-time parse: an unset value — or any spelling
 * the shell does not recognize — means the default. The select therefore
 * shows what a window close would actually do, never a stale label.
 */
export function effectiveCloseBehavior(stored: string | null | undefined): CloseBehavior {
  return isCloseBehavior(stored) ? stored : DEFAULT_CLOSE_BEHAVIOR;
}

/**
 * Reads the persisted close behavior as the value in effect. Never
 * rejects: without the bridge or on an unreadable row the answer is the
 * default, which is also what the shell falls back to.
 */
export async function getCloseBehavior(): Promise<CloseBehavior> {
  if (!hasTauriBridge()) return DEFAULT_CLOSE_BEHAVIOR;
  try {
    return effectiveCloseBehavior(
      await invoke<string | null>("get_setting", { key: CLOSE_BEHAVIOR_KEY }),
    );
  } catch (error) {
    console.warn("settings: could not read the close behavior, keeping the default", error);
    return DEFAULT_CLOSE_BEHAVIOR;
  }
}

/**
 * Persists the close behavior. Rejects when the write does not land —
 * the general section reverts the select and reports the failure.
 */
export async function setCloseBehavior(value: CloseBehavior): Promise<void> {
  await invoke("set_setting", { key: CLOSE_BEHAVIOR_KEY, value });
}

// ---------------------------------------------------------------------------
// The library location (T U.15, read-only)
// ---------------------------------------------------------------------------

/**
 * The library root as display text, or `null` when it cannot be resolved
 * (browser preview, or the engine state being unavailable — which the
 * command itself reports). Read-only display: relocating the library
 * takes a migration and is not offered.
 */
export async function getLibraryDirectory(): Promise<string | null> {
  if (!hasTauriBridge()) return null;
  try {
    return await invoke<string | null>("get_library_directory");
  } catch (error) {
    console.warn("settings: could not read the library directory", error);
    return null;
  }
}

// ---------------------------------------------------------------------------
// The library root picker (J6-H1, deferred from Phase 3)
// ---------------------------------------------------------------------------

export const LIBRARY_ROOT_KEY = "library.root";

export async function pickLibraryDirectory(): Promise<string | null> {
  if (!hasTauriBridge()) return null;
  try {
    return await invoke<string | null>("pick_library_directory");
  } catch (error) {
    console.warn("settings: the directory picker failed", error);
    return null;
  }
}

export async function getLibraryRootSetting(): Promise<string | null> {
  if (!hasTauriBridge()) return null;
  try {
    return await invoke<string | null>("get_setting", { key: LIBRARY_ROOT_KEY });
  } catch (error) {
    console.warn("settings: could not read the library.root setting", error);
    return null;
  }
}

export async function setLibraryRootSetting(path: string): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: LIBRARY_ROOT_KEY, value: path });
  } catch (error) {
    console.warn("settings: could not persist the library root", error);
  }
}

// ---------------------------------------------------------------------------
// The system-notification switch (T 4.2, FR-SH-12)
// ---------------------------------------------------------------------------

/**
 * Settings-table key holding whether system notifications are on — read by
 * the shell (`app::notification` in Rust) every time a run finishes, so a
 * plain write takes effect without a restart.
 */
export const NOTIFICATIONS_ENABLED_KEY = "notifications.enabled";

/** The documented default: system notifications are on until the user turns them off. */
export const DEFAULT_NOTIFICATIONS_ENABLED = true;

/** The value in effect for a stored row: an unset value — or anything that is not a boolean (a drifted row) — means the default. */
export function effectiveNotificationsEnabled(stored: unknown): boolean {
  return typeof stored === "boolean" ? stored : DEFAULT_NOTIFICATIONS_ENABLED;
}

/**
 * Reads the switch as the value in effect. Never rejects: without the
 * bridge, or on an unreadable row (corrupted text — the typed command
 * rejects it loudly; a drifted answer that is not a boolean), the answer
 * is the default, which is also what the shell falls back to.
 */
export async function getNotificationsEnabled(): Promise<boolean> {
  if (!hasTauriBridge()) return DEFAULT_NOTIFICATIONS_ENABLED;
  try {
    return effectiveNotificationsEnabled(
      await invoke<unknown>("get_setting_bool", { key: NOTIFICATIONS_ENABLED_KEY }),
    );
  } catch (error) {
    console.warn("settings: could not read the notification switch, keeping the default", error);
    return DEFAULT_NOTIFICATIONS_ENABLED;
  }
}

/**
 * Persists the switch. Rejects when the write does not land — the
 * notifications section reverts the switch and reports the failure.
 */
export async function setNotificationsEnabled(value: boolean): Promise<void> {
  await invoke("set_setting_bool", { key: NOTIFICATIONS_ENABLED_KEY, value });
}

// ---------------------------------------------------------------------------
// The clipboard-listen switch (T 4.1, FR-SH-03)
// ---------------------------------------------------------------------------

/**
 * Settings-table key holding whether clipboard listening is on — read by
 * the shell's Rust-side listener every tick (`app::clipboard` in Rust),
 * so a plain write takes effect without a restart.
 */
export const CLIPBOARD_LISTEN_KEY = "clipboard.listen_enabled";

/**
 * The documented default: listening is on until the user turns it off
 * (FR-SH-03 names the switch but not the default; the N1 scenario's
 * given and the notification switch's precedent both point here — the
 * Rust side keeps the same default).
 */
export const DEFAULT_CLIPBOARD_LISTEN = true;

/** The value in effect for a stored row: anything but a boolean (a drifted row) means the default. */
export function effectiveClipboardListen(stored: unknown): boolean {
  return typeof stored === "boolean" ? stored : DEFAULT_CLIPBOARD_LISTEN;
}

/**
 * Reads the switch as the value in effect. Never rejects: without the
 * bridge, or on an unreadable row (corrupted text — the typed command
 * rejects it loudly), the answer is the default, which is also what the
 * shell's listener falls back to.
 */
export async function getClipboardListen(): Promise<boolean> {
  if (!hasTauriBridge()) return DEFAULT_CLIPBOARD_LISTEN;
  try {
    return effectiveClipboardListen(
      await invoke<unknown>("get_setting_bool", { key: CLIPBOARD_LISTEN_KEY }),
    );
  } catch (error) {
    console.warn(
      "settings: could not read the clipboard-listen switch, keeping the default",
      error,
    );
    return DEFAULT_CLIPBOARD_LISTEN;
  }
}

/**
 * Persists the switch. Rejects when the write does not land — the
 * general section reverts the switch and reports the failure.
 */
export async function setClipboardListen(value: boolean): Promise<void> {
  await invoke("set_setting_bool", { key: CLIPBOARD_LISTEN_KEY, value });
}

// ---------------------------------------------------------------------------
// The autostart switch (T 4.4, FR-SH-07)
// ---------------------------------------------------------------------------

/**
 * Settings-table key holding whether the app launches at login — the
 * dedicated `set_autostart_enabled` command moves the OS registration
 * and this row in lockstep (registration first, row only when it
 * landed), so the two can never disagree.
 */
export const AUTOSTART_ENABLED_KEY = "autostart.enabled";

/**
 * The documented default: autostart is off until the user turns it on
 * (FR-SH-07 names the switch but not the default; the phase pins the
 * default to off — a fresh install never registers itself with the OS
 * unasked; the Rust side keeps the same default).
 */
export const DEFAULT_AUTOSTART = false;

/** The value in effect for a stored row: anything but a boolean (a drifted row) means the default. */
export function effectiveAutostart(stored: unknown): boolean {
  return typeof stored === "boolean" ? stored : DEFAULT_AUTOSTART;
}

/**
 * Reads the switch as the value in effect. Never rejects: without the
 * bridge, or on an unreadable row (corrupted text — the typed command
 * rejects it loudly), the answer is the default, which is also what the
 * Rust side falls back to.
 */
export async function getAutostartEnabled(): Promise<boolean> {
  if (!hasTauriBridge()) return DEFAULT_AUTOSTART;
  try {
    return effectiveAutostart(await invoke<unknown>("get_autostart_enabled"));
  } catch (error) {
    console.warn("settings: could not read the autostart switch, keeping the default", error);
    return DEFAULT_AUTOSTART;
  }
}

/**
 * Applies the switch — the OS registration first, the stored row only
 * when the registration change landed. Rejects (with the readable
 * error) when the OS refused the registration: the general section
 * reverts the switch and reports the failure, and the stored row keeps
 * the value that is really in effect.
 */
export async function setAutostartEnabled(value: boolean): Promise<void> {
  await invoke("set_autostart_enabled", { value });
}

// ---------------------------------------------------------------------------
// The battery idle-protection switch (T B2-02, TSK-10)
// ---------------------------------------------------------------------------

/**
 * Settings-table key holding whether the battery idle protection is on —
 * the dedicated `set_battery_idle_protection` command persists the row and
 * flips the scheduler's live guard flag in one step (persist-then-flip), so
 * a plain row write cannot leave the stored bit and the live behavior apart.
 */
export const BATTERY_IDLE_PROTECTION_KEY = "download.battery_idle_protection";

/**
 * The rule's default: the protection is on until the user turns it off
 * (TSK-10's configurable-off exemption — the rule makes the protection
 * the norm, the off switch the exemption; the Rust side keeps the same
 * default).
 */
export const DEFAULT_BATTERY_IDLE_PROTECTION = true;

/** The value in effect for a stored row: anything but a boolean (a drifted row) means the default. */
export function effectiveBatteryIdleProtection(stored: unknown): boolean {
  return typeof stored === "boolean" ? stored : DEFAULT_BATTERY_IDLE_PROTECTION;
}

/**
 * Reads the switch's live value (the guard the scheduler's idle predicate
 * reads — the row and the live bit move together through the dedicated
 * command and the startup initialization). Never rejects: without the
 * bridge, or on an unreadable answer, the default stands.
 */
export async function getBatteryIdleProtection(): Promise<boolean> {
  if (!hasTauriBridge()) return DEFAULT_BATTERY_IDLE_PROTECTION;
  try {
    return effectiveBatteryIdleProtection(
      await invoke<unknown>("get_battery_idle_protection"),
    );
  } catch (error) {
    console.warn(
      "settings: could not read the battery protection switch, keeping the default",
      error,
    );
    return DEFAULT_BATTERY_IDLE_PROTECTION;
  }
}

/**
 * Applies the switch through the dedicated command (persist the row, then
 * flip the scheduler's live guard — a generic row write cannot move the
 * live flag). Rejects when the write does not land: the download section
 * reverts the switch and reports the failure.
 */
export async function setBatteryIdleProtection(value: boolean): Promise<void> {
  await invoke("set_battery_idle_protection", { value });
}
