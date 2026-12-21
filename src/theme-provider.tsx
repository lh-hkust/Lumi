import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { listen } from "@tauri-apps/api/event";

import {
  applyVibrancyState,
  deleteCustomTheme as deleteCustomThemeModule,
  getCurrentTheme,
  getCustomThemes,
  getReduceMotionPreference,
  getThemeState,
  getVibrancyPreference,
  getVibrancyState,
  importCustomThemeJSON as importCustomThemeModule,
  refreshReduceMotion,
  refreshSystemTheme,
  refreshVibrancy,
  resolveReduceMotion,
  saveCustomTheme as saveCustomThemeModule,
  setReduceMotion as setReduceMotionModule,
  setTheme as setThemeModule,
  setVibrancyEnabled as setVibrancyEnabledModule,
  type CustomTheme,
  type PresetId,
  type ReduceMotionPreference,
  type ResolvedTheme,
  type ThemeImportResult,
  type ThemePreference,
  type VibrancyState,
  type VibrancyStateView,
} from "@/theme";

/**
 * Theme context (T 0.6, extended by M6 T6.3): class/attribute-strategy
 * theming on top of src/theme.ts.
 *
 * The document state is owned by src/theme.ts (applied pre-render by
 * main.tsx to avoid a startup flash); this provider mirrors the module
 * state into React, follows the OS while the preference is "system"
 * (color and reduced-motion channels), and routes every switch through
 * the module so it applies instantly and persists warn-only.
 */

interface ThemeContextValue {
  /** The user preference: system / a preset / custom:<id>. */
  theme: ThemePreference;
  /** The concrete chrome mode currently applied (light/dark). */
  resolvedTheme: ResolvedTheme;
  /** The preset backing the document (a custom theme's base). */
  resolvedPreset: PresetId;
  /** Switches the theme: applies instantly, then persists. */
  setTheme: (theme: ThemePreference) => void;
  /** The saved custom themes, in insertion order. */
  customThemes: readonly CustomTheme[];
  /** Stores one custom theme (sanitized); returns the stored definition. */
  saveCustomTheme: (theme: unknown) => CustomTheme | null;
  /** Removes one custom theme; an active one falls back to its base. */
  deleteCustomTheme: (id: string) => void;
  /** Imports one JSON definition (sanitized); corrupt input answers a code. */
  importCustomTheme: (text: string) => ThemeImportResult;
  /** The reduced-motion preference (system/on/off). */
  reduceMotion: ReduceMotionPreference;
  /** Whether motion is killed right now (either channel hitting). */
  reduceMotionActive: boolean;
  /** Switches the reduced-motion preference: applies instantly, persists. */
  setReduceMotion: (preference: ReduceMotionPreference) => void;
  /** The native-vibrancy toggle mirror (M7 T7.3, D-3 binary on/off). */
  vibrancyEnabled: boolean;
  /** The material state the Rust machine last reported (native/css/opaque). */
  vibrancyState: VibrancyState;
  /** Switches native vibrancy: applies through the sync, persists warn-only. */
  setVibrancyEnabled: (enabled: boolean) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

const SYSTEM_DARK_QUERY = "(prefers-color-scheme: dark)";
const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";
const REDUCED_TRANSPARENCY_QUERY = "(prefers-reduced-transparency: reduce)";
const VIBRANCY_STATE_EVENT = "vibrancy_state_changed";

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [theme, setThemeState] = useState<ThemePreference>(() => getCurrentTheme());
  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() => getThemeState().mode);
  const [resolvedPreset, setResolvedPreset] = useState<PresetId>(() => getThemeState().base);
  const [customThemes, setCustomThemes] = useState<readonly CustomTheme[]>(() => getCustomThemes());
  const [reduceMotion, setReduceMotionState] = useState<ReduceMotionPreference>(() =>
    getReduceMotionPreference(),
  );
  const [reduceMotionActive, setReduceMotionActive] = useState<boolean>(() =>
    resolveReduceMotion(getReduceMotionPreference()),
  );
  const [vibrancyEnabled, setVibrancyEnabledState] = useState<boolean>(
    () => getVibrancyPreference() === "on",
  );
  const [vibrancyState, setVibrancyState] = useState<VibrancyState>(() => getVibrancyState());

  // Follow the OS while the preference is "system": the color channel
  // re-resolves warm/night, and realign once on entering system mode in
  // case the OS changed since boot.
  useEffect(() => {
    if (theme !== "system") return;
    const media = window.matchMedia(SYSTEM_DARK_QUERY);
    const onChange = () => {
      const mode = refreshSystemTheme();
      setResolvedTheme(mode);
      setResolvedPreset(getThemeState().base);
    };
    onChange();
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [theme]);

  // Follow the OS reduced-motion channel while the preference is "system".
  useEffect(() => {
    if (reduceMotion !== "system") return;
    const media = window.matchMedia(REDUCED_MOTION_QUERY);
    const onChange = () => setReduceMotionActive(refreshReduceMotion());
    onChange();
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [reduceMotion]);

  // M7 T7.3: the OS reduced-transparency channel outranks the user toggle
  // (design §3) — a change re-syncs the material machine regardless of the
  // theme preference. Boot already synced before the first frame; this
  // effect only listens for later OS changes.
  useEffect(() => {
    const media = window.matchMedia(REDUCED_TRANSPARENCY_QUERY);
    const onChange = () => {
      void refreshVibrancy().then(() => setVibrancyState(getVibrancyState()));
    };
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);

  // M7 T7.3: the Rust machine emits its state on every sync (and any future
  // degradation lane); the document attribute and the React mirror follow.
  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listen<VibrancyStateView>(VIBRANCY_STATE_EVENT, (event) => {
      applyVibrancyState(event.payload);
      setVibrancyState(event.payload.state);
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const changeTheme = useCallback((next: ThemePreference) => {
    // The module writes the document synchronously — the React mirror
    // follows, so the switch never waits for a render to land.
    void setThemeModule(next);
    setThemeState(next);
    const state = getThemeState();
    setResolvedTheme(state.mode);
    setResolvedPreset(state.base);
  }, []);

  const saveCustomTheme = useCallback((input: unknown) => {
    const stored = saveCustomThemeModule(input);
    setCustomThemes(getCustomThemes());
    // Editing the active custom theme re-applied the document in the
    // module; keep the React mirror honest.
    const state = getThemeState();
    setResolvedTheme(state.mode);
    setResolvedPreset(state.base);
    return stored;
  }, []);

  const deleteCustomTheme = useCallback((id: string) => {
    deleteCustomThemeModule(id);
    setCustomThemes(getCustomThemes());
    setThemeState(getCurrentTheme());
    const state = getThemeState();
    setResolvedTheme(state.mode);
    setResolvedPreset(state.base);
  }, []);

  const importCustomTheme = useCallback((text: string): ThemeImportResult => {
    const result = importCustomThemeModule(text);
    setCustomThemes(getCustomThemes());
    return result;
  }, []);

  const changeReduceMotion = useCallback((next: ReduceMotionPreference) => {
    void setReduceMotionModule(next);
    setReduceMotionState(getReduceMotionPreference());
    setReduceMotionActive(resolveReduceMotion(getReduceMotionPreference()));
  }, []);

  const changeVibrancy = useCallback((enabled: boolean) => {
    // The module applies through the Rust sync first, then persists
    // warn-only; the mirrors follow the module's authoritative getters.
    void setVibrancyEnabledModule(enabled).then(() => {
      setVibrancyEnabledState(getVibrancyPreference() === "on");
      setVibrancyState(getVibrancyState());
    });
  }, []);

  const value = useMemo<ThemeContextValue>(
    () => ({
      theme,
      resolvedTheme,
      resolvedPreset,
      setTheme: changeTheme,
      customThemes,
      saveCustomTheme,
      deleteCustomTheme,
      importCustomTheme,
      reduceMotion,
      reduceMotionActive,
      setReduceMotion: changeReduceMotion,
      vibrancyEnabled,
      vibrancyState,
      setVibrancyEnabled: changeVibrancy,
    }),
    [
      theme,
      resolvedTheme,
      resolvedPreset,
      changeTheme,
      customThemes,
      saveCustomTheme,
      deleteCustomTheme,
      importCustomTheme,
      reduceMotion,
      reduceMotionActive,
      changeReduceMotion,
      vibrancyEnabled,
      vibrancyState,
      changeVibrancy,
    ],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

/**
 * Access to the current theme context. Must be used inside ThemeProvider.
 */
// eslint-disable-next-line react-refresh/only-export-components -- context hook, not a component
export function useTheme(): ThemeContextValue {
  const context = useContext(ThemeContext);
  if (!context) {
    throw new Error("useTheme must be used within a ThemeProvider");
  }
  return context;
}
