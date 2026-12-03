import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

import {
  getCurrentTheme,
  refreshSystemTheme,
  resolveTheme,
  setTheme as setThemeModule,
  type ResolvedTheme,
  type SupportedTheme,
} from "@/theme";

/**
 * Theme context (T 0.6): class-strategy theming on top of src/theme.ts.
 *
 * The document class is owned by src/theme.ts (applied pre-render by
 * main.tsx to avoid a startup flash); this provider mirrors the module
 * state into React, follows the OS while the preference is "system", and
 * routes switches through setTheme so they apply instantly and persist.
 */

interface ThemeContextValue {
  /** The user preference, including "system". */
  theme: SupportedTheme;
  /** The concrete theme currently applied to the document. */
  resolvedTheme: ResolvedTheme;
  /** Switches the theme: applies instantly, then persists. */
  setTheme: (theme: SupportedTheme) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

const SYSTEM_DARK_QUERY = "(prefers-color-scheme: dark)";

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [theme, setThemeState] = useState<SupportedTheme>(() => getCurrentTheme());
  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() =>
    resolveTheme(getCurrentTheme()),
  );

  // Follow OS theme changes while the preference is "system"; realign once
  // when entering system mode in case the OS changed since boot.
  useEffect(() => {
    if (theme !== "system") return;
    const media = window.matchMedia(SYSTEM_DARK_QUERY);
    const onChange = () => setResolvedTheme(refreshSystemTheme());
    setResolvedTheme(refreshSystemTheme());
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [theme]);

  const changeTheme = useCallback((next: SupportedTheme) => {
    setThemeState(next);
    setResolvedTheme(resolveTheme(next));
    void setThemeModule(next);
  }, []);

  const value = useMemo<ThemeContextValue>(
    () => ({ theme, resolvedTheme, setTheme: changeTheme }),
    [theme, resolvedTheme, changeTheme],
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
