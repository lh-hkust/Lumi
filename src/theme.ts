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

/**
 * Mirrors the applied theme onto the native window chrome (T U.8 /
 * trial feedback #1): dispatches the `sync_window_theme` IPC command
 * with the *preference* so the title bar follows the same rule the
 * content does — light/dark force the chrome to match, `system`
 * un-forces it onto the OS. The command reaches every open window (main
 * + login), so no chrome drifts out of sync.
 *
 * Error-silent by contract: a window-API hiccup must never roll the UI
 * back — the failure is warned and forgotten (the persistence write
 * below keeps the same stance).
 */
async function syncWindowTheme(theme: SupportedTheme): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("sync_window_theme", { preference: theme });
  } catch (error) {
    console.warn("theme: the window chrome sync failed", error);
  }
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
  // The window chrome follows the preference the content just applied
  // (T U.8): the boot path aligns the title bar before the shell paints.
  void syncWindowTheme(currentTheme);
}

/**
 * Switches the UI theme immediately, then persists the choice.
 *
 * The class toggle is synchronous (no React render in between), so the
 * switch applies instantly; the settings write happens afterwards.
 * The window chrome mirrors the switch (T U.8) — title bar and content
 * land on the same theme in the same breath, not one OS-reboot apart.
 */
export async function setTheme(theme: SupportedTheme): Promise<void> {
  currentTheme = theme;
  applyThemeClass(resolveTheme(theme));
  void syncWindowTheme(theme);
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
 * The window chrome is re-synced with the `system` preference (T U.8):
 * un-forced, it tracks the same OS change the content just picked up.
 */
export function refreshSystemTheme(): ResolvedTheme {
  const resolved = resolveSystemTheme();
  applyThemeClass(resolved);
  void syncWindowTheme(currentTheme);
  return resolved;
}
