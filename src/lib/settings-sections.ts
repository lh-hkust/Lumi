/**
 * The lit-up settings sections' controller seam (T U.15, UX-R1-09): the
 * pure half of the settings page's download / content / general sections.
 *
 * The page's sections are thin — a `useReducer` shell over this module.
 * Every value the page shows comes from a `load*` function here, and every
 * edit goes through an `apply*` function that follows one contract
 * (persist-then-apply, the engine's own order):
 *
 * 1. write the row through the typed IPC command (the concurrency limit
 *    through its dedicated command, which also moves the live gate);
 * 2. read the value back **from the store / the engine** — the read-back,
 *    not the write's return, decides what the page shows;
 * 3. answer one {@link ApplyOutcome}: the values now in effect, and on a
 *    failure the stable {@link SettingsErrorCode} the section maps onto
 *    locale copy. A write that did not land reverts the control instead
 *    of displaying a state that is not in effect (the "no fake switch"
 *    rule, enforced at the data seam).
 *
 * No React, no window: the invoke seam is mocked in the tests and every
 * branch — success, rejected write, read-back mismatch, the engine's own
 * refusals — is table-driven.
 */

import { freshInstallOptions, previewNaming, type ContentSwitches } from "@/lib/acquisition";
import {
  effectiveNamingTemplate,
  effectiveQuality,
  effectiveSwitch,
  loadDownloadDefaults,
  readContentSwitch,
  readNamingTemplate,
  readQuality,
  writeContentSwitch,
  writeNamingTemplate,
  writeQuality,
  QUALITY_VALUES,
  type ContentSwitchKey,
} from "@/lib/download-defaults";
import { getRedownloadMissing, setRedownloadMissing } from "@/lib/recovery";
import {
  DEFAULT_AUTOSTART,
  DEFAULT_BATTERY_IDLE_PROTECTION,
  DEFAULT_CLIPBOARD_LISTEN,
  DEFAULT_CLOSE_BEHAVIOR,
  DEFAULT_CONCURRENCY,
  getAutostartEnabled,
  getBatteryIdleProtection,
  getClipboardListen,
  getCloseBehavior,
  getConcurrencyLimit,
  getLibraryDirectory,
  getLibraryRootSetting,
  getNotificationsEnabled,
  isValidConcurrency,
  pickLibraryDirectory,
  setAutostartEnabled,
  setBatteryIdleProtection,
  setClipboardListen,
  setCloseBehavior,
  setConcurrencyLimit,
  setLibraryRootSetting,
  setNotificationsEnabled,
  type CloseBehavior,
} from "@/settings";

// ---------------------------------------------------------------------------
// Outcomes
// ---------------------------------------------------------------------------

/**
 * Why an edit did not take effect — stable codes the sections map onto
 * locale keys (never raw command text: the user reads copy, not errors).
 */
export type SettingsErrorCode =
  /** The write was refused or did not land (the generic revert lane). */
  | "save_failed"
  /** The last enabled content switch cannot be turned off. */
  | "no_content_selected"
  /** The engine rejected the naming template. */
  | "invalid_naming_template"
  /** The naming template field is blank. */
  | "required";

/** The result of one edit: the values now in effect, and whether the edit landed. */
export type ApplyOutcome<T> =
  { ok: true; values: T } | { ok: false; values: T; error: SettingsErrorCode };

// ---------------------------------------------------------------------------
// Section values
// ---------------------------------------------------------------------------

/** The download section's values. */
export interface DownloadValues {
  /** The run-concurrency limit in effect (TSK-05: 1–8, the engine's live gate). */
  concurrency: number;
  /** Whether a work whose file is missing is re-collected by the next task covering it. */
  redownloadMissing: boolean;
  /**
   * Whether the idle triggers rest while the host runs on battery (TSK-10's
   * configurable-off protection, default on — the rule makes the protection
   * the norm, the off switch the exemption).
   */
  batteryIdleProtection: boolean;
  /** The library root as display text; `null` when it is unavailable. Read-only. */
  libraryDirectory: string | null;
  pendingLibraryRoot: string | null;
}

/** The content section's values: the global download defaults a new task samples. */
export interface ContentValues {
  /** The five content switches (FR-DL-08). */
  switches: ContentSwitches;
  /** The quality spelling (`"highest"` or a named tier). */
  quality: string;
  /** The saved naming template. */
  namingTemplate: string;
  /** The engine-computed location preview of the saved template; `null` when it does not validate. */
  templatePreview: string | null;
}

/** The general section's window-close value (FR-SH-02). */
export interface CloseBehaviorValues {
  closeBehavior: CloseBehavior;
}

/** The notifications section's value (FR-SH-12): whether system notifications are on. */
export interface NotificationValues {
  enabled: boolean;
}

/** The general section's clipboard-listen value (FR-SH-03): whether the listener watches. */
export interface ClipboardListenValues {
  listen: boolean;
}

/** The download section's values before anything was read (controls stay disabled until loaded). */
export const INITIAL_DOWNLOAD_VALUES: DownloadValues = {
  concurrency: DEFAULT_CONCURRENCY,
  redownloadMissing: false,
  batteryIdleProtection: DEFAULT_BATTERY_IDLE_PROTECTION,
  libraryDirectory: null,
  pendingLibraryRoot: null,
};

const FRESH_INSTALL_OPTIONS = freshInstallOptions();

/** The content section's values before anything was read: the fresh-install defaults. */
export const INITIAL_CONTENT_VALUES: ContentValues = {
  switches: FRESH_INSTALL_OPTIONS.switches,
  quality: FRESH_INSTALL_OPTIONS.quality,
  namingTemplate: FRESH_INSTALL_OPTIONS.naming_template,
  templatePreview: null,
};

/** The general section's close-behavior value before anything was read. */
export const INITIAL_CLOSE_BEHAVIOR_VALUES: CloseBehaviorValues = {
  closeBehavior: DEFAULT_CLOSE_BEHAVIOR,
};

/** The notifications section's value before anything was read. */
export const INITIAL_NOTIFICATION_VALUES: NotificationValues = {
  enabled: true,
};

/** The general section's clipboard-listen value before anything was read. */
export const INITIAL_CLIPBOARD_LISTEN_VALUES: ClipboardListenValues = {
  listen: DEFAULT_CLIPBOARD_LISTEN,
};

/** The general section's autostart value (T 4.4, FR-SH-07): whether the app launches at login. */
export interface AutostartValues {
  /** Whether the OS login entry is registered (the switch's stored row, default off). */
  enabled: boolean;
}

/** The general section's autostart value before anything was read. */
export const INITIAL_AUTOSTART_VALUES: AutostartValues = {
  enabled: DEFAULT_AUTOSTART,
};

// ---------------------------------------------------------------------------
// Loads
// ---------------------------------------------------------------------------

/** Reads the download section's five values (never rejects). */
export async function loadDownloadValues(): Promise<DownloadValues> {
  const [concurrency, redownloadMissing, batteryIdleProtection, libraryDirectory, pendingLibraryRoot] =
    await Promise.all([
      getConcurrencyLimit(),
      getRedownloadMissing(),
      getBatteryIdleProtection(),
      getLibraryDirectory(),
      getLibraryRootSetting(),
    ]);
  return { concurrency, redownloadMissing, batteryIdleProtection, libraryDirectory, pendingLibraryRoot };
}

/**
 * Computes the location preview of a naming template through the engine's
 * own validation (the J1 drawer's preview command, built-in sample).
 * `null` when the template is rejected or the preview is unreachable —
 * the saved template then shows no preview rather than a wrong one.
 */
async function templatePreviewOf(template: string): Promise<string | null> {
  try {
    return (await previewNaming(template, null)).relative_path;
  } catch {
    return null;
  }
}

/** Reads the content section's values: the persisted defaults plus the saved template's preview. */
export async function loadContentValues(): Promise<ContentValues> {
  const defaults = await loadDownloadDefaults();
  return {
    switches: defaults.switches,
    quality: defaults.quality,
    namingTemplate: defaults.naming_template,
    templatePreview: await templatePreviewOf(defaults.naming_template),
  };
}

/** Reads the general section's close behavior as the value in effect (never rejects). */
export async function loadCloseBehaviorValues(): Promise<CloseBehaviorValues> {
  return { closeBehavior: await getCloseBehavior() };
}

/** Reads the notifications section's switch as the value in effect (never rejects). */
export async function loadNotificationValues(): Promise<NotificationValues> {
  return { enabled: await getNotificationsEnabled() };
}

/** Reads the general section's clipboard-listen switch as the value in effect (never rejects). */
export async function loadClipboardListenValues(): Promise<ClipboardListenValues> {
  return { listen: await getClipboardListen() };
}

/** Reads the general section's autostart switch as the value in effect (never rejects). */
export async function loadAutostartValues(): Promise<AutostartValues> {
  return { enabled: await getAutostartEnabled() };
}

/**
 * Opens the native directory picker and persists the path as `library.root` (J6-H1).
 */
export async function applyLibraryRoot(
  current: DownloadValues,
): Promise<ApplyOutcome<DownloadValues>> {
  const picked = await pickLibraryDirectory();
  if (picked === null) {
    return { ok: true, values: current };
  }
  await setLibraryRootSetting(picked);
  const stored = await getLibraryRootSetting();
  return stored === picked
    ? { ok: true, values: { ...current, pendingLibraryRoot: stored } }
    : { ok: false, values: { ...current, pendingLibraryRoot: stored }, error: "save_failed" };
}

// ---------------------------------------------------------------------------
// Applies — the download section
// ---------------------------------------------------------------------------

/**
 * Moves the run-concurrency limit: the command persists it and resizes the
 * live gate; the engine's live value is read back and must equal the
 * request. A refused value or a failed write answers the limit still in
 * effect with `save_failed`.
 */
export async function applyConcurrency(
  current: DownloadValues,
  limit: number,
): Promise<ApplyOutcome<DownloadValues>> {
  if (!isValidConcurrency(limit)) {
    return { ok: false, values: current, error: "save_failed" };
  }
  try {
    await setConcurrencyLimit(limit);
  } catch (error) {
    console.warn("settings-sections: the concurrency limit was refused", error);
    return {
      ok: false,
      values: { ...current, concurrency: await getConcurrencyLimit() },
      error: "save_failed",
    };
  }
  const inEffect = await getConcurrencyLimit();
  return inEffect === limit
    ? { ok: true, values: { ...current, concurrency: inEffect } }
    : { ok: false, values: { ...current, concurrency: inEffect }, error: "save_failed" };
}

/** Flips the fetch-boundary redownload switch; the store's read-back decides the shown state. */
export async function applyRedownloadMissing(
  current: DownloadValues,
  value: boolean,
): Promise<ApplyOutcome<DownloadValues>> {
  await setRedownloadMissing(value);
  const inEffect = await getRedownloadMissing();
  return inEffect === value
    ? { ok: true, values: { ...current, redownloadMissing: inEffect } }
    : { ok: false, values: { ...current, redownloadMissing: inEffect }, error: "save_failed" };
}

/**
 * Flips the battery idle protection through the dedicated command (the
 * row and the scheduler's live guard move together — a rejected write
 * reverts the switch to the guard's live read-back); the live read-back
 * decides the shown state.
 */
export async function applyBatteryIdleProtection(
  current: DownloadValues,
  value: boolean,
): Promise<ApplyOutcome<DownloadValues>> {
  try {
    await setBatteryIdleProtection(value);
  } catch (error) {
    console.warn("settings-sections: the battery protection switch was refused", error);
    return {
      ok: false,
      values: { ...current, batteryIdleProtection: await getBatteryIdleProtection() },
      error: "save_failed",
    };
  }
  const inEffect = await getBatteryIdleProtection();
  return inEffect === value
    ? { ok: true, values: { ...current, batteryIdleProtection: inEffect } }
    : { ok: false, values: { ...current, batteryIdleProtection: inEffect }, error: "save_failed" };
}

/**
 * Opens the native directory picker and persists the path as `library.root` (J6-H1).
 */
export async function applyLibraryRoot(
  current: DownloadValues,
): Promise<ApplyOutcome<DownloadValues>> {
  const picked = await pickLibraryDirectory();
  if (picked === null) {
    return { ok: true, values: current };
  }
  await setLibraryRootSetting(picked);
  const stored = await getLibraryRootSetting();
  return stored === picked
    ? { ok: true, values: { ...current, pendingLibraryRoot: stored } }
    : { ok: false, values: { ...current, pendingLibraryRoot: stored }, error: "save_failed" };
}

// ---------------------------------------------------------------------------
// Applies — the content section
// ---------------------------------------------------------------------------

/** Mirrors the engine's `ContentSwitches::none_enabled`. */
export function noContentSelected(switches: ContentSwitches): boolean {
  return !Object.values(switches).some(Boolean);
}

/**
 * Whether the switch may be turned off: the engine refuses a task with
 * nothing to save (`no_content_selected`), so the defaults must keep at
 * least one switch on — the last one stays.
 */
export function canTurnOffSwitch(switches: ContentSwitches, key: ContentSwitchKey): boolean {
  if (!switches[key]) return true;
  return (Object.entries(switches) as [ContentSwitchKey, boolean][]).some(
    ([other, enabled]) => other !== key && enabled,
  );
}

/**
 * Writes one content switch. The last enabled switch is refused before
 * any IPC (`no_content_selected` — the same rule the engine applies to a
 * task); otherwise the row is written and read back through the engine's
 * own tolerant read.
 */
export async function applyContentSwitch(
  current: ContentValues,
  key: ContentSwitchKey,
  value: boolean,
): Promise<ApplyOutcome<ContentValues>> {
  if (value === current.switches[key]) {
    return { ok: true, values: current };
  }
  if (!value && !canTurnOffSwitch(current.switches, key)) {
    return { ok: false, values: current, error: "no_content_selected" };
  }
  try {
    await writeContentSwitch(key, value);
  } catch (error) {
    console.warn(`settings-sections: the ${key} switch could not be saved`, error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const fallback = current.switches[key];
  const inEffect = effectiveSwitch(await readContentSwitch(key).catch(() => null), fallback);
  if (inEffect !== value) {
    return {
      ok: false,
      values: { ...current, switches: { ...current.switches, [key]: inEffect } },
      error: "save_failed",
    };
  }
  return { ok: true, values: { ...current, switches: { ...current.switches, [key]: value } } };
}

/** Persists the quality spelling (normalized the way the engine reads it) and reads it back. */
export async function applyQuality(
  current: ContentValues,
  value: string,
): Promise<ApplyOutcome<ContentValues>> {
  const requested = effectiveQuality(value);
  try {
    await writeQuality(requested);
  } catch (error) {
    console.warn("settings-sections: the quality could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = effectiveQuality(await readQuality().catch(() => null));
  return inEffect === requested
    ? { ok: true, values: { ...current, quality: inEffect } }
    : { ok: false, values: { ...current, quality: inEffect }, error: "save_failed" };
}

/**
 * Saves the naming template: blank is refused (`required`), the engine's
 * own preview command validates it before anything is written (an illegal
 * variable answers `invalid_naming_template` and nothing is persisted),
 * then the row is written and read back; the successful preview becomes
 * the section's location preview.
 */
export async function applyNamingTemplate(
  current: ContentValues,
  template: string,
): Promise<ApplyOutcome<ContentValues>> {
  const requested = template.trim();
  if (requested === "") {
    return { ok: false, values: current, error: "required" };
  }
  let preview: string | null;
  try {
    preview = (await previewNaming(requested, null)).relative_path;
  } catch (error) {
    const code =
      typeof error === "object" && error !== null && "code" in error ? String(error.code) : "";
    if (code !== "invalid_naming_template") {
      console.warn("settings-sections: the naming template could not be validated", error);
    }
    return {
      ok: false,
      values: current,
      error: code === "invalid_naming_template" ? "invalid_naming_template" : "save_failed",
    };
  }
  try {
    await writeNamingTemplate(requested);
  } catch (error) {
    console.warn("settings-sections: the naming template could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = effectiveNamingTemplate(await readNamingTemplate().catch(() => null));
  return inEffect === requested
    ? { ok: true, values: { ...current, namingTemplate: inEffect, templatePreview: preview } }
    : { ok: false, values: { ...current, namingTemplate: inEffect }, error: "save_failed" };
}

/**
 * Opens the native directory picker and persists the path as `library.root` (J6-H1).
 */
export async function applyLibraryRoot(
  current: DownloadValues,
): Promise<ApplyOutcome<DownloadValues>> {
  const picked = await pickLibraryDirectory();
  if (picked === null) {
    return { ok: true, values: current };
  }
  await setLibraryRootSetting(picked);
  const stored = await getLibraryRootSetting();
  return stored === picked
    ? { ok: true, values: { ...current, pendingLibraryRoot: stored } }
    : { ok: false, values: { ...current, pendingLibraryRoot: stored }, error: "save_failed" };
}

// ---------------------------------------------------------------------------
// Applies — the general section
// ---------------------------------------------------------------------------

/**
 * Persists the window-close behavior. The shell reads the row at every
 * window close, so the stored value is the behavior; it is read back and
 * must equal the request.
 */
export async function applyCloseBehavior(
  current: CloseBehaviorValues,
  value: CloseBehavior,
): Promise<ApplyOutcome<CloseBehaviorValues>> {
  try {
    await setCloseBehavior(value);
  } catch (error) {
    console.warn("settings-sections: the close behavior could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = await getCloseBehavior();
  return inEffect === value
    ? { ok: true, values: { closeBehavior: inEffect } }
    : { ok: false, values: { ...current, closeBehavior: inEffect }, error: "save_failed" };
}

/**
 * Opens the native directory picker and persists the path as `library.root` (J6-H1).
 */
export async function applyLibraryRoot(
  current: DownloadValues,
): Promise<ApplyOutcome<DownloadValues>> {
  const picked = await pickLibraryDirectory();
  if (picked === null) {
    return { ok: true, values: current };
  }
  await setLibraryRootSetting(picked);
  const stored = await getLibraryRootSetting();
  return stored === picked
    ? { ok: true, values: { ...current, pendingLibraryRoot: stored } }
    : { ok: false, values: { ...current, pendingLibraryRoot: stored }, error: "save_failed" };
}

// ---------------------------------------------------------------------------
// Applies — the notifications section
// ---------------------------------------------------------------------------

/**
 * Flips the system-notification switch (FR-SH-12). The shell reads the row
 * whenever a run finishes, so the stored value is the behavior; it is read
 * back and must equal the request.
 */
export async function applyNotificationsEnabled(
  current: NotificationValues,
  value: boolean,
): Promise<ApplyOutcome<NotificationValues>> {
  try {
    await setNotificationsEnabled(value);
  } catch (error) {
    console.warn("settings-sections: the notification switch could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = await getNotificationsEnabled();
  return inEffect === value
    ? { ok: true, values: { enabled: inEffect } }
    : { ok: false, values: { ...current, enabled: inEffect }, error: "save_failed" };
}

/**
 * Flips the clipboard-listen switch (FR-SH-03). The shell's Rust-side
 * listener reads the row every tick, so the stored value is the
 * behavior; it is read back and must equal the request.
 */
export async function applyClipboardListen(
  current: ClipboardListenValues,
  value: boolean,
): Promise<ApplyOutcome<ClipboardListenValues>> {
  try {
    await setClipboardListen(value);
  } catch (error) {
    console.warn("settings-sections: the clipboard-listen switch could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = await getClipboardListen();
  return inEffect === value
    ? { ok: true, values: { listen: inEffect } }
    : { ok: false, values: { ...current, listen: inEffect }, error: "save_failed" };
}

/**
 * Flips the autostart switch (FR-SH-07). The write command moves the OS
 * registration first and the stored row only when that landed, so a
 * refused registration rejects here — the switch reverts, and the read
 * back (the row as the value in effect) must equal the request.
 */
export async function applyAutostartEnabled(
  current: AutostartValues,
  value: boolean,
): Promise<ApplyOutcome<AutostartValues>> {
  try {
    await setAutostartEnabled(value);
  } catch (error) {
    console.warn("settings-sections: the autostart switch could not be saved", error);
    return { ok: false, values: current, error: "save_failed" };
  }
  const inEffect = await getAutostartEnabled();
  return inEffect === value
    ? { ok: true, values: { enabled: inEffect } }
    : { ok: false, values: { ...current, enabled: inEffect }, error: "save_failed" };
}

// ---------------------------------------------------------------------------
// The applied-state reducer (shared by the sections)
// ---------------------------------------------------------------------------

/** One section's live state: the values in effect, an in-flight apply, and the last failure. */
export interface AppliedState<T> {
  values: T;
  /** An apply is in flight, or the first read has not landed yet (the section's controls are disabled meanwhile). */
  busy: boolean;
  /** Whether the persisted values were read at least once. */
  loaded: boolean;
  /** The last apply's failure code; `null` when the values in effect are the user's latest request. */
  error: SettingsErrorCode | null;
}

export type AppliedAction<T> =
  /** The persisted values were read. */
  | { type: "loaded"; values: T }
  /** An edit was submitted — the section shows the request optimistically until it settles. */
  | { type: "apply-started"; values: T }
  /** The edit settled: `error` is `null` when it landed, else why it did not. */
  | { type: "apply-settled"; values: T; error: SettingsErrorCode | null };

/** The state before anything was read: `busy` until the load lands, so no control acts on unknown values. */
export function initialAppliedState<T>(values: T): AppliedState<T> {
  return { values, busy: true, loaded: false, error: null };
}

/** Applies one action (pure — returns the next state, never mutates). */
export function appliedReducer<T>(
  state: AppliedState<T>,
  action: AppliedAction<T>,
): AppliedState<T> {
  switch (action.type) {
    case "loaded":
      return { values: action.values, busy: false, loaded: true, error: null };
    case "apply-started":
      return { values: action.values, busy: true, loaded: state.loaded, error: null };
    case "apply-settled":
      return { values: action.values, busy: false, loaded: state.loaded, error: action.error };
    default: {
      // Exhaustiveness guard: a new action type must extend the reducer.
      const unexpected: never = action;
      throw new Error(`unknown settings-section action: ${JSON.stringify(unexpected)}`);
    }
  }
}

/** The quality select's choices: the fixed tiers, plus the stored spelling itself when it is not one of them. */
export function qualityOptions(stored: string): string[] {
  return QUALITY_VALUES.includes(stored as (typeof QUALITY_VALUES)[number])
    ? [...QUALITY_VALUES]
    : [...QUALITY_VALUES, stored];
}
