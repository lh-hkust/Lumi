import { invoke } from "@tauri-apps/api/core";

import { shellCapabilities } from "@/lib/shell-capabilities";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";

import enUS from "./locales/en-US.json";
import zhCN from "./locales/zh-CN.json";

/** Languages shipped with bundled locale resources. zh-CN is default and fallback. */
export const SUPPORTED_LANGUAGES = ["zh-CN", "en-US"] as const;
export type SupportedLanguage = (typeof SUPPORTED_LANGUAGES)[number];

/** Language used before a persisted value has been read. */
export const DEFAULT_LANGUAGE: SupportedLanguage = "zh-CN";

/** Settings-table key holding the persisted UI language (T 0.3 IPC commands). */
export const LANGUAGE_SETTING_KEY = "ui.language";

export function isSupportedLanguage(value: unknown): value is SupportedLanguage {
  return typeof value === "string" && (SUPPORTED_LANGUAGES as readonly string[]).includes(value);
}

// Single "translation" namespace with statically bundled resources, so init
// is synchronous and components never suspend waiting for a backend.
void i18next.use(initReactI18next).init({
  lng: DEFAULT_LANGUAGE,
  fallbackLng: DEFAULT_LANGUAGE,
  resources: {
    "zh-CN": { translation: zhCN },
    "en-US": { translation: enUS },
  },
  // React already escapes rendered text; i18next must not double-escape.
  interpolation: { escapeValue: false },
  parseMissingKeyHandler: (key: string) => {
    const lastSegment = key.split(".").pop() ?? key;
    return `[${lastSegment}]`;
  },
});

// Dev-only fixture locale key: the `fixture` platform's display name is
// injected at runtime only in DEV builds so Vite tree-shakes the string
// from the production bundle. The static locale JSON keys are managed
// by others (i18n gate enforces parity — the static keys will be removed
// separately by the locales owner).
if (import.meta.env.DEV) {
  // UX-R1-01: `deep` is mandatory — without it the bundle replaces the
  // whole static `library` subtree (shallow merge) and every library.*
  // key renders raw. `deep` extends the existing tree; `overwrite` makes
  // the injected keys win where they overlap (here: only the new one).
  i18next.addResourceBundle(
    "zh-CN",
    "translation",
    { library: { browse: { platform: { fixture: "fixture" } } } },
    /*deep*/ true,
    /*overwrite*/ true,
  );
  i18next.addResourceBundle(
    "en-US",
    "translation",
    { library: { browse: { platform: { fixture: "fixture" } } } },
    /*deep*/ true,
    /*overwrite*/ true,
  );
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Applies the language persisted in the settings table.
 *
 * Called once from main.tsx before the first React render, so the shell
 * never flashes the default language on startup. Outside the Tauri shell
 * (plain browser preview) there is no settings store: keep the default.
 */
export async function applyPersistedLanguage(): Promise<void> {
  if (!hasTauriBridge()) return;
  let stored: unknown;
  try {
    stored = await invoke<string | null>("get_setting", { key: LANGUAGE_SETTING_KEY });
  } catch (error) {
    console.warn("i18n: could not read the persisted language, keeping the default", error);
    return;
  }
  if (isSupportedLanguage(stored) && stored !== i18next.resolvedLanguage) {
    await i18next.changeLanguage(stored);
  }
}

i18next.on("languageChanged", (lng: string) => {
  if (typeof document !== "undefined") {
    document.documentElement.lang = lng;
    const title = i18next.t("app.title");
    if (title && !title.startsWith("[") && !title.endsWith("]")) {
      document.title = title;
    }
  }
});

/**
 * Switches the UI language immediately, then persists the choice.
 *
 * changeLanguage resolves after react-i18next re-renders its subscribers
 * (the "switch applies instantly" requirement); the settings write happens
 * afterwards and a persistence failure must never roll the UI back.
 */
export async function setLanguage(language: SupportedLanguage): Promise<void> {
  await i18next.changeLanguage(language);
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: LANGUAGE_SETTING_KEY, value: language });
    // The tray menu is built Rust-side from the persisted language (T 0.4);
    // rebuild it after the write so its labels follow the switch (FR-SH-08).
    // T 6.3 (FR-MD-03-A2): only a shell that assembled the tray sends the
    // rebuild — the capability declaration gates the call (a mobile build
    // has no tray, and the command is cfg(desktop)-gated there, so the
    // call would only produce a console warning).
    if ((await shellCapabilities()).tray) {
      await invoke("refresh_tray_menu");
    }
  } catch (error) {
    console.warn("i18n: could not persist the language choice or refresh the tray menu", error);
  }
}
