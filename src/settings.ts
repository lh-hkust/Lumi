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
