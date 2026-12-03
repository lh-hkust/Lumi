import { invoke } from "@tauri-apps/api/core";

/**
 * Theme model and persistence (T 0.6), mirroring the ui.language pipeline
 * from T 0.7: the persisted theme is applied before the first React render
 * so the shell never flashes the wrong theme, switching applies immediately
 * (class strategy on <html>), and the settings write happens afterwards —
 * a persistence failure must never roll the UI back.
 */

/** Themes shipped with the token layer (src/index.css :root / .dark). */
export const SUPPORTED_THEMES = ["light", "dark", "system"] as const;
export type SupportedTheme = (typeof SUPPORTED_THEMES)[number];

/** The concrete theme after "system" has been resolved against the OS. */
export type ResolvedTheme = "light" | "dark";

/** Theme used before a persisted value has been read. */
export const DEFAULT_THEME: SupportedTheme = "system";

/** Settings-table key holding the persisted UI theme (T 0.3 IPC commands). */
export const THEME_SETTING_KEY = "ui.theme";

const SYSTEM_DARK_QUERY = "(prefers-color-scheme: dark)";

export function isSupportedTheme(value: unknown): value is SupportedTheme {
  return typeof value === "string" && (SUPPORTED_THEMES as readonly string[]).includes(value);
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** The OS preference; light when matchMedia is unavailable (SSR safety). */
export function resolveSystemTheme(): ResolvedTheme {
  if (typeof window === "undefined" || !window.matchMedia) return "light";
  return window.matchMedia(SYSTEM_DARK_QUERY).matches ? "dark" : "light";
}

export function resolveTheme(theme: SupportedTheme): ResolvedTheme {
  return theme === "system" ? resolveSystemTheme() : theme;
}

/** Class strategy: the token layer's dark set is scoped under .dark. */
function applyThemeClass(resolved: ResolvedTheme): void {
  if (typeof document === "undefined") return;
  document.documentElement.classList.toggle("dark", resolved === "dark");
}

let currentTheme: SupportedTheme = DEFAULT_THEME;

export function getCurrentTheme(): SupportedTheme {
  return currentTheme;
}

/**
 * Applies the theme persisted in the settings table.
 *
 * Called once from main.tsx before the first React render, so the shell
 * never flashes the default theme on startup. Outside the Tauri shell
 * (plain browser preview) there is no settings store: keep the default.
 */
export async function applyPersistedTheme(): Promise<void> {
  if (hasTauriBridge()) {
    let stored: unknown;
    try {
      stored = await invoke<string | null>("get_setting", { key: THEME_SETTING_KEY });
    } catch (error) {
      console.warn("theme: could not read the persisted theme, keeping the default", error);
    }
    if (isSupportedTheme(stored)) currentTheme = stored;
  }
  applyThemeClass(resolveTheme(currentTheme));
}

/**
 * Switches the UI theme immediately, then persists the choice.
 *
 * The class toggle is synchronous (no React render in between), so the
 * switch applies instantly; the settings write happens afterwards.
 */
export async function setTheme(theme: SupportedTheme): Promise<void> {
  currentTheme = theme;
  applyThemeClass(resolveTheme(theme));
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: THEME_SETTING_KEY, value: theme });
  } catch (error) {
    console.warn("theme: could not persist the theme choice", error);
  }
}

/**
 * Re-resolves the OS theme and applies it to the document.
 *
 * Callers use this on matchMedia change events while the preference is
 * "system"; it reports the freshly resolved theme for state updates.
 */
export function refreshSystemTheme(): ResolvedTheme {
  const resolved = resolveSystemTheme();
  applyThemeClass(resolved);
  return resolved;
}
