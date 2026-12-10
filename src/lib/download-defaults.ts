import { invoke } from "@tauri-apps/api/core";

import { freshInstallOptions, type ContentSwitches, type DownloadOptions } from "@/lib/acquisition";

/**
 * The global download defaults (FR-DL-08/09, T U.15): the `download.*`
 * rows the engine samples into every task created without explicit
 * options, and — since T U.15 — the seed of the smart bar's session
 * options (the J1/J2/J5 flows pass explicit options, so the library page
 * reads these rows on mount and the settings page edits them).
 *
 * Mirrors the engine's own read path (`core::acquisition::options`):
 * every key falls back to the fresh-install default when it is unset or
 * unreadable, the quality spelling is normalized the way
 * `QualityChoice::parse` normalizes it, and a blank template means the
 * default template. The two sides address one row set — the Rust
 * integration suite pins the key spellings against this file.
 */

/** The settings-table keys the engine's `options::setting_keys` reads. */
export const DOWNLOAD_SETTING_KEYS = {
  video: "download.video",
  cover: "download.cover",
  music: "download.music",
  avatar: "download.avatar",
  metadata_json: "download.metadata_json",
  quality: "download.quality",
  naming_template: "download.naming_template",
} as const;

/** One content switch (the five FR-DL-08 names). */
export type ContentSwitchKey = keyof ContentSwitches;

/** The quality select's fixed choices (the engine accepts any label). */
export const QUALITY_VALUES = ["highest", "1080p", "720p", "540p"] as const;

/** The quality spelling for "take the highest available tier". */
export const DEFAULT_QUALITY = "highest";

/** The fresh-install snapshot the fallbacks read from (never mutated). */
const FRESH_INSTALL = freshInstallOptions();

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// ---------------------------------------------------------------------------
// Effective values (the engine's tolerant reads, mirrored)
// ---------------------------------------------------------------------------

/** Mirrors `SettingsOptionsSource::bool_or`: unset or unreadable → the fallback. */
export function effectiveSwitch(stored: boolean | null | undefined, fallback: boolean): boolean {
  return typeof stored === "boolean" ? stored : fallback;
}

/**
 * Mirrors `QualityChoice::parse`: blank or `highest` (any case) selects
 * the highest tier; any other non-blank value is a named tier, trimmed.
 */
export function effectiveQuality(stored: string | null | undefined): string {
  const trimmed = typeof stored === "string" ? stored.trim() : "";
  return trimmed === "" || trimmed.toLowerCase() === DEFAULT_QUALITY ? DEFAULT_QUALITY : trimmed;
}

/** Mirrors the template read: a blank value degrades to the default template. */
export function effectiveNamingTemplate(stored: string | null | undefined): string {
  return typeof stored === "string" && stored.trim() !== ""
    ? stored
    : FRESH_INSTALL.naming_template;
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

/** Reads one boolean row; `null` when unset. Rejects on an unreadable row. */
function readBool(key: string): Promise<boolean | null> {
  return invoke<boolean | null>("get_setting_bool", { key });
}

/** Reads one text row; `null` when unset. Rejects on an unreadable row. */
function readString(key: string): Promise<string | null> {
  return invoke<string | null>("get_setting", { key });
}

/** Reads one content switch; `null` when the row is unset. */
export async function readContentSwitch(key: ContentSwitchKey): Promise<boolean | null> {
  return readBool(DOWNLOAD_SETTING_KEYS[key]);
}

/** Reads the stored quality spelling; `null` when the row is unset. */
export async function readQuality(): Promise<string | null> {
  return readString(DOWNLOAD_SETTING_KEYS.quality);
}

/** Reads the stored naming template; `null` when the row is unset. */
export async function readNamingTemplate(): Promise<string | null> {
  return readString(DOWNLOAD_SETTING_KEYS.naming_template);
}

/** Reads one row for the loader; `null` when the row is unset. */
interface RowReader<T> {
  (): Promise<T | null>;
}

/**
 * One tolerant read (the loader's per-key rule): an unset row answers the
 * fallback, and so does an unreadable one — warned, never thrown.
 */
async function readOrFallback<T>(key: string, fallback: T, read: RowReader<T>): Promise<T> {
  try {
    return (await read()) ?? fallback;
  } catch (error) {
    console.warn(`download-defaults: could not read ${key}; keeping the default`, error);
    return fallback;
  }
}

/**
 * Reads the persisted global download defaults — the exact options a task
 * created without explicit options would sample right now.
 *
 * Never rejects: outside the Tauri shell (plain browser preview) and on
 * any unreadable key the answer keeps that key's fresh-install default
 * (warned, not thrown) — the same tolerance the engine applies, so a
 * damaged row can neither break the paste-and-collect journey nor the
 * settings page. The listing filters are per-task drawer settings and
 * stay "no filters" here.
 */
export async function loadDownloadDefaults(): Promise<DownloadOptions> {
  const fresh = freshInstallOptions();
  if (!hasTauriBridge()) return fresh;

  const tolerant = readOrFallback;
  const keys = DOWNLOAD_SETTING_KEYS;
  const defaults = FRESH_INSTALL.switches;
  const [video, cover, music, avatar, metadataJson, quality, namingTemplate] = await Promise.all([
    tolerant(keys.video, defaults.video, () => readBool(keys.video)),
    tolerant(keys.cover, defaults.cover, () => readBool(keys.cover)),
    tolerant(keys.music, defaults.music, () => readBool(keys.music)),
    tolerant(keys.avatar, defaults.avatar, () => readBool(keys.avatar)),
    tolerant(keys.metadata_json, defaults.metadata_json, () => readBool(keys.metadata_json)),
    tolerant(keys.quality, null, () => readString(keys.quality)),
    tolerant(keys.naming_template, null, () => readString(keys.naming_template)),
  ]);

  return {
    switches: {
      video: effectiveSwitch(video, defaults.video),
      cover: effectiveSwitch(cover, defaults.cover),
      music: effectiveSwitch(music, defaults.music),
      avatar: effectiveSwitch(avatar, defaults.avatar),
      metadata_json: effectiveSwitch(metadataJson, defaults.metadata_json),
    },
    quality: effectiveQuality(quality),
    naming_template: effectiveNamingTemplate(namingTemplate),
    listing: fresh.listing,
  };
}

// ---------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------

// The writes reject where the page's older bindings warn and swallow: the
// settings controllers turn a rejection into the section's revert-and-report
// lane, so a switch that failed to persist never reads as "on".

/** Persists one content switch (`"1"` / `"0"`). */
export async function writeContentSwitch(key: ContentSwitchKey, value: boolean): Promise<void> {
  await invoke("set_setting_bool", { key: DOWNLOAD_SETTING_KEYS[key], value });
}

/** Persists the quality spelling (`"highest"` or a named tier). */
export async function writeQuality(value: string): Promise<void> {
  await invoke("set_setting", { key: DOWNLOAD_SETTING_KEYS.quality, value });
}

/** Persists the work-layer naming template. */
export async function writeNamingTemplate(value: string): Promise<void> {
  await invoke("set_setting", { key: DOWNLOAD_SETTING_KEYS.naming_template, value });
}
