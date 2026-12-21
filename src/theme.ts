import { invoke } from "@tauri-apps/api/core";

/**
 * Theme engine and token registry (M6 T6.3, design/spec/themes.md).
 *
 * Keeps the T 0.6 pipeline semantics the phase package pins as "good
 * foundation": the persisted theme is applied before the first React
 * render (no startup flash), switching applies synchronously (class /
 * attribute / inline-variable strategy, no React render in between), the
 * window chrome mirrors the resolved mode through `sync_window_theme`,
 * and a persistence failure never rolls the UI back (warn-and-forget).
 *
 * Layers:
 * - Three built-in presets (warm / night / stream) with complete oklch
 *   palettes. The CSS token layer (src/index.css) carries the same tables
 *   keyed by [data-theme]; `src/theme-tokens.test.ts` binds the two so they
 *   cannot drift. Preset application is attribute-only.
 * - `system` follows the OS: light -> warm, dark -> night (themes.md §4.2).
 * - Custom themes = base preset + overrides, derived by the mechanical
 *   rules of themes.md §3.1.1 (accent hue, surface hue, cross-mode L/C
 *   table with a deterministic contrast guard, density table), merged
 *   over the complete preset table so a missing field always falls back.
 *   Custom application writes the resolved palette as inline CSS variables
 *   on <html> over the base preset's table.
 * - Legacy persisted values map at read time: light -> warm, dark -> night.
 * - Reduced motion has two channels (OS preference + ui.reduceMotion),
 *   resolved into <html data-reduced-motion> before the first frame.
 */

// ---------------------------------------------------------------------------
// Preferences, presets, keys
// ---------------------------------------------------------------------------

/** The built-in preset ids (themes.md §1). */
export const PRESET_IDS = ["warm", "night", "stream"] as const;
export type PresetId = (typeof PRESET_IDS)[number];

/** The directly selectable preferences; custom themes use `custom:<id>`. */
export const THEME_PREFERENCES = ["system", "warm", "night", "stream"] as const;

/** A theme preference: a built-in choice, the OS follower, or a custom id. */
export type ThemePreference = (typeof THEME_PREFERENCES)[number] | `custom:${string}`;

/** The concrete chrome mode after resolution (light/dark, themes.md §4.3). */
export type ResolvedTheme = "light" | "dark";

/** Preference used before a persisted value has been read. */
export const DEFAULT_THEME: ThemePreference = "system";

/** Settings-table key holding the persisted theme preference (T 0.3 IPC). */
export const THEME_SETTING_KEY = "ui.theme";

/** Settings-table key holding the custom-theme definition map (themes.md §4.1). */
export const CUSTOM_THEMES_SETTING_KEY = "ui.theme.custom";

/** Settings-table key holding the reduced-motion preference (themes.md §4.1). */
export const REDUCE_MOTION_SETTING_KEY = "ui.reduceMotion";

/** The reduced-motion channels: follow the OS, force kill, force keep. */
export const REDUCE_MOTION_VALUES = ["system", "on", "off"] as const;
export type ReduceMotionPreference = (typeof REDUCE_MOTION_VALUES)[number];
export const DEFAULT_REDUCE_MOTION: ReduceMotionPreference = "system";

/** Settings-table key holding the binary native-vibrancy preference (M7 T7.3, D-3). */
export const VIBRANCY_SETTING_KEY = "ui.vibrancy";

/** The native-vibrancy toggle values (Lead D-3: binary on/off, default on). */
export const VIBRANCY_VALUES = ["on", "off"] as const;
export type VibrancyPreference = (typeof VIBRANCY_VALUES)[number];
export const DEFAULT_VIBRANCY: VibrancyPreference = "on";

/** The three chrome-material states the Rust machine reports (vibrancy-design §3.2). */
export type VibrancyState = "native" | "css" | "opaque";

/** The IPC/event view of the vibrancy state (reason is a diagnostic code). */
export interface VibrancyStateView {
  state: VibrancyState;
  reason: string | null;
}

const SYSTEM_DARK_QUERY = "(prefers-color-scheme: dark)";
const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";
const REDUCED_TRANSPARENCY_QUERY = "(prefers-reduced-transparency: reduce)";

/** Custom ids are map keys and preference suffixes: keep them boring. */
export function isValidCustomId(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(value);
}

export function isPresetId(value: unknown): value is PresetId {
  return typeof value === "string" && (PRESET_IDS as readonly string[]).includes(value);
}

/**
 * Read-time normalization of a persisted `ui.theme` row (themes.md §4.2):
 * the legacy light/dark spellings map onto the new presets, `system` and
 * the new values pass through, `custom:<id>` needs a well-formed id.
 * Anything else (unset, drifted, hostile) answers null — the caller keeps
 * the default instead of guessing.
 */
export function normalizeThemePreference(stored: unknown): ThemePreference | null {
  if (stored === "light") return "warm";
  if (stored === "dark") return "night";
  if (typeof stored === "string" && (THEME_PREFERENCES as readonly string[]).includes(stored)) {
    return stored as (typeof THEME_PREFERENCES)[number];
  }
  if (typeof stored === "string" && stored.startsWith("custom:")) {
    const id = stored.slice("custom:".length);
    if (isValidCustomId(id)) return `custom:${id}`;
  }
  return null;
}

/** True for every preference the engine accepts (including legacy spellings). */
export function isThemePreference(value: unknown): value is ThemePreference {
  return normalizeThemePreference(value) !== null;
}

export function isReduceMotionPreference(value: unknown): value is ReduceMotionPreference {
  return typeof value === "string" && (REDUCE_MOTION_VALUES as readonly string[]).includes(value);
}

// ---------------------------------------------------------------------------
// oklch model (the token layer's color language; no color library, PB-7)
// ---------------------------------------------------------------------------

/** An oklch color: L 0..1, C >= 0, h in degrees, optional alpha in percent. */
export interface Oklch {
  l: number;
  c: number;
  h: number;
  /** Alpha as a percentage (10 = 10%); undefined means opaque. */
  alpha?: number;
}

/** Round away floating-point noise so formatted values stay authored-clean. */
function round4(value: number): number {
  return Math.round(value * 10000) / 10000;
}

/** Format an oklch color exactly the way the token tables spell it. */
export function oklchToString(color: Oklch): string {
  const base = `oklch(${round4(color.l)} ${round4(color.c)} ${round4(color.h)}`;
  return color.alpha === undefined ? `${base})` : `${base} / ${round4(color.alpha)}%)`;
}

const OKLCH_PATTERN =
  /^oklch\(\s*(-?[0-9]*\.?[0-9]+%?)\s+(-?[0-9]*\.?[0-9]+%?)\s+(-?[0-9]*\.?[0-9]+(?:deg)?)\s*(?:\/\s*([0-9]*\.?[0-9]+%?)\s*)?\)$/i;

/**
 * Parse a strict `oklch(L C h[/ alpha])` string. Percentages are accepted
 * (L 100% = 1, C 100% = 0.4, alpha 10% = 10); `deg` on the hue is accepted.
 * Returns null for anything malformed — never throws.
 */
export function parseOklch(value: string): Oklch | null {
  const match = OKLCH_PATTERN.exec(value.trim());
  if (!match) return null;
  const number = (raw: string, percentScale: number): number => {
    if (raw.endsWith("%")) return Number.parseFloat(raw) / percentScale;
    return Number.parseFloat(raw);
  };
  const l = number(match[1], 100);
  const c = match[2].endsWith("%")
    ? (Number.parseFloat(match[2]) / 100) * 0.4
    : Number.parseFloat(match[2]);
  const h = Number.parseFloat(match[3]);
  // Alpha is stored in percent: "10%" stays 10, a 0.5 fraction becomes 50.
  const alpha =
    match[4] === undefined
      ? undefined
      : match[4].endsWith("%")
        ? Number.parseFloat(match[4])
        : Number.parseFloat(match[4]) * 100;
  if (![l, c, h].every(Number.isFinite)) return null;
  if (l < 0 || l > 1 || c < 0) return null;
  if (alpha !== undefined && (!Number.isFinite(alpha) || alpha < 0 || alpha > 100)) return null;
  return { l, c, h, ...(alpha === undefined ? {} : { alpha }) };
}

// ---------------------------------------------------------------------------
// The preset registry (themes.md §2 — complete palettes, structured)
// ---------------------------------------------------------------------------

/** The semantic color vocabulary (themes.md §2 + §2.4 charts). */
export const COLOR_TOKENS = [
  "--background",
  "--foreground",
  "--card",
  "--card-foreground",
  "--popover",
  "--popover-foreground",
  "--primary",
  "--primary-foreground",
  "--secondary",
  "--secondary-foreground",
  "--muted",
  "--muted-foreground",
  "--accent",
  "--accent-foreground",
  "--destructive",
  "--border",
  "--input",
  "--ring",
  "--favorite",
  "--favorite-foreground",
  "--love",
  "--love-foreground",
  "--add",
  "--add-foreground",
  "--restore",
  "--restore-foreground",
  "--sidebar",
  "--sidebar-foreground",
  "--sidebar-primary",
  "--sidebar-primary-foreground",
  "--sidebar-accent",
  "--sidebar-accent-foreground",
  "--sidebar-border",
  "--sidebar-ring",
  "--chart-1",
  "--chart-2",
  "--chart-3",
  "--chart-4",
  "--chart-5",
] as const;
export type ColorToken = (typeof COLOR_TOKENS)[number];

/** The layout tokens (themes.md §2.4); not color-overridable. */
export const LAYOUT_TOKENS = [
  "--radius",
  "--content-max",
  "--sidebar-w",
  "--card-min",
  "--grid-gap",
  "--card-pad",
] as const;
export type LayoutToken = (typeof LAYOUT_TOKENS)[number];

export type LayoutValues = Record<LayoutToken, string>;
export type ColorPalette = Record<ColorToken, Oklch>;

export interface PresetTheme {
  id: PresetId;
  mode: ResolvedTheme;
  colors: ColorPalette;
  layout: LayoutValues;
}

/** Shorthand for the authored tables below. */
function lc(l: number, c: number, h: number, alpha?: number): Oklch {
  return { l, c, h, ...(alpha === undefined ? {} : { alpha }) };
}

const WARM_COLORS: ColorPalette = {
  "--background": lc(0.985, 0.006, 85),
  "--foreground": lc(0.25, 0.02, 60),
  "--card": lc(1, 0, 0),
  "--card-foreground": lc(0.25, 0.02, 60),
  "--popover": lc(1, 0, 0),
  "--popover-foreground": lc(0.25, 0.02, 60),
  "--primary": lc(0.59, 0.137, 63.2),
  "--primary-foreground": lc(0.15, 0.03, 63),
  "--secondary": lc(0.96, 0.015, 80),
  "--secondary-foreground": lc(0.35, 0.03, 60),
  "--muted": lc(0.96, 0.012, 80),
  "--muted-foreground": lc(0.52, 0.03, 65),
  "--accent": lc(0.94, 0.04, 75),
  "--accent-foreground": lc(0.35, 0.06, 60),
  "--destructive": lc(0.577, 0.245, 27.325),
  "--border": lc(0.92, 0.015, 80),
  "--input": lc(0.92, 0.015, 80),
  "--ring": lc(0.59, 0.137, 63.2),
  "--favorite": lc(0.8, 0.16, 85),
  "--favorite-foreground": lc(0.3, 0.06, 70),
  "--love": lc(0.65, 0.19, 25),
  "--love-foreground": lc(0.2, 0.04, 25),
  "--add": lc(0.6, 0.11, 182),
  "--add-foreground": lc(0.2, 0.04, 182),
  "--restore": lc(0.7, 0.16, 159),
  "--restore-foreground": lc(0.25, 0.05, 160),
  "--sidebar": lc(0.97, 0.012, 78),
  "--sidebar-foreground": lc(0.3, 0.02, 60),
  "--sidebar-primary": lc(0.59, 0.137, 63.2),
  "--sidebar-primary-foreground": lc(0.15, 0.03, 63),
  "--sidebar-accent": lc(0.94, 0.035, 76),
  "--sidebar-accent-foreground": lc(0.35, 0.05, 60),
  "--sidebar-border": lc(0.92, 0.015, 80),
  "--sidebar-ring": lc(0.59, 0.137, 63.2),
  "--chart-1": lc(0.59, 0.137, 63),
  "--chart-2": lc(0.6, 0.11, 182),
  "--chart-3": lc(0.65, 0.19, 25),
  "--chart-4": lc(0.7, 0.16, 159),
  "--chart-5": lc(0.55, 0.12, 300),
};

const NIGHT_COLORS: ColorPalette = {
  "--background": lc(0.17, 0.02, 265),
  "--foreground": lc(0.95, 0.01, 85),
  "--card": lc(0.22, 0.02, 265),
  "--card-foreground": lc(0.95, 0.01, 85),
  "--popover": lc(0.24, 0.02, 265),
  "--popover-foreground": lc(0.95, 0.01, 85),
  "--primary": lc(0.82, 0.14, 85),
  "--primary-foreground": lc(0.2, 0.03, 70),
  "--secondary": lc(0.27, 0.02, 265),
  "--secondary-foreground": lc(0.92, 0.01, 85),
  "--muted": lc(0.27, 0.02, 265),
  "--muted-foreground": lc(0.7, 0.02, 265),
  "--accent": lc(0.3, 0.03, 265),
  "--accent-foreground": lc(0.95, 0.01, 85),
  "--destructive": lc(0.704, 0.191, 22.216),
  "--border": lc(1, 0, 0, 10),
  "--input": lc(1, 0, 0, 15),
  "--ring": lc(0.82, 0.14, 85),
  "--favorite": lc(0.85, 0.16, 90),
  "--favorite-foreground": lc(0.25, 0.05, 80),
  "--love": lc(0.72, 0.18, 25),
  "--love-foreground": lc(0.2, 0.04, 25),
  "--add": lc(0.75, 0.12, 182),
  "--add-foreground": lc(0.2, 0.04, 182),
  "--restore": lc(0.8, 0.16, 159),
  "--restore-foreground": lc(0.22, 0.05, 160),
  "--sidebar": lc(0.2, 0.02, 265),
  "--sidebar-foreground": lc(0.92, 0.01, 85),
  "--sidebar-primary": lc(0.82, 0.14, 85),
  "--sidebar-primary-foreground": lc(0.2, 0.03, 70),
  "--sidebar-accent": lc(0.28, 0.025, 265),
  "--sidebar-accent-foreground": lc(0.95, 0.01, 85),
  "--sidebar-border": lc(1, 0, 0, 10),
  "--sidebar-ring": lc(0.82, 0.14, 85),
  "--chart-1": lc(0.82, 0.14, 85),
  "--chart-2": lc(0.75, 0.12, 182),
  "--chart-3": lc(0.72, 0.18, 25),
  "--chart-4": lc(0.8, 0.16, 159),
  "--chart-5": lc(0.7, 0.12, 300),
};

const STREAM_COLORS: ColorPalette = {
  "--background": lc(0.98, 0.005, 200),
  "--foreground": lc(0.25, 0.02, 220),
  "--card": lc(1, 0, 0),
  "--card-foreground": lc(0.25, 0.02, 220),
  "--popover": lc(1, 0, 0),
  "--popover-foreground": lc(0.25, 0.02, 220),
  "--primary": lc(0.59, 0.09, 190),
  "--primary-foreground": lc(0.15, 0.02, 190),
  "--secondary": lc(0.96, 0.01, 200),
  "--secondary-foreground": lc(0.35, 0.02, 220),
  "--muted": lc(0.96, 0.008, 200),
  "--muted-foreground": lc(0.52, 0.02, 210),
  "--accent": lc(0.94, 0.03, 190),
  "--accent-foreground": lc(0.35, 0.04, 190),
  "--destructive": lc(0.577, 0.245, 27.325),
  "--border": lc(0.92, 0.01, 200),
  "--input": lc(0.92, 0.01, 200),
  "--ring": lc(0.59, 0.09, 190),
  "--favorite": lc(0.8, 0.16, 85),
  "--favorite-foreground": lc(0.3, 0.06, 70),
  "--love": lc(0.65, 0.19, 25),
  "--love-foreground": lc(0.2, 0.04, 25),
  "--add": lc(0.6, 0.11, 182),
  "--add-foreground": lc(0.2, 0.04, 182),
  "--restore": lc(0.7, 0.16, 159),
  "--restore-foreground": lc(0.25, 0.05, 160),
  "--sidebar": lc(0.97, 0.008, 200),
  "--sidebar-foreground": lc(0.3, 0.02, 220),
  "--sidebar-primary": lc(0.59, 0.09, 190),
  "--sidebar-primary-foreground": lc(0.15, 0.02, 190),
  "--sidebar-accent": lc(0.94, 0.025, 190),
  "--sidebar-accent-foreground": lc(0.35, 0.03, 190),
  "--sidebar-border": lc(0.92, 0.01, 200),
  "--sidebar-ring": lc(0.59, 0.09, 190),
  "--chart-1": lc(0.59, 0.09, 190),
  "--chart-2": lc(0.7, 0.13, 159),
  "--chart-3": lc(0.65, 0.15, 25),
  "--chart-4": lc(0.75, 0.12, 85),
  "--chart-5": lc(0.6, 0.1, 300),
};

/** The three built-in presets (themes.md §2.1–§2.4, authored values). */
export const PRESETS: Record<PresetId, PresetTheme> = {
  warm: {
    id: "warm",
    mode: "light",
    colors: WARM_COLORS,
    layout: {
      "--radius": "0.625rem",
      "--content-max": "none",
      "--sidebar-w": "13rem",
      "--card-min": "11rem",
      "--grid-gap": "0.75rem",
      "--card-pad": "0.5rem",
    },
  },
  night: {
    id: "night",
    mode: "dark",
    colors: NIGHT_COLORS,
    layout: {
      "--radius": "0.75rem",
      "--content-max": "90rem",
      "--sidebar-w": "13rem",
      "--card-min": "13rem",
      "--grid-gap": "1rem",
      "--card-pad": "0.5rem",
    },
  },
  stream: {
    id: "stream",
    mode: "light",
    colors: STREAM_COLORS,
    layout: {
      "--radius": "0.5rem",
      "--content-max": "37.5rem",
      "--sidebar-w": "13rem",
      "--card-min": "100%",
      "--grid-gap": "0.5rem",
      "--card-pad": "0.75rem",
    },
  },
};

/** The formatted CSS value of one preset color token. */
export function presetColorValue(preset: PresetId, token: ColorToken): string {
  return oklchToString(PRESETS[preset].colors[token]);
}

// ---------------------------------------------------------------------------
// Contrast math (the deterministic audit algorithm, T6.2 color-audit-v2)
// ---------------------------------------------------------------------------

/** oklch -> linear sRGB (the OKLab matrices; no gamma re-decode). */
function oklchToLinear(l: number, c: number, h: number): [number, number, number] {
  const hr = (h * Math.PI) / 180;
  const a = c * Math.cos(hr);
  const b = c * Math.sin(hr);
  const l_ = l + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = l - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = l - 0.0894841775 * a - 1.291485548 * b;
  const lc3 = l_ ** 3;
  const mc3 = m_ ** 3;
  const sc3 = s_ ** 3;
  return [
    4.0767416621 * lc3 - 3.3077115913 * mc3 + 0.2309699292 * sc3,
    -1.2684380046 * lc3 + 2.6097574011 * mc3 - 0.3413193965 * sc3,
    -0.0041960863 * lc3 - 0.7034186147 * mc3 + 1.707614701 * sc3,
  ];
}

/**
 * Reduce chroma (keep L/h) until the color fits the sRGB gamut, so the
 * contrast math runs on realizable light — the audit's own convention.
 */
function gamutMap(l: number, c: number, h: number): [number, number, number] {
  let chroma = c;
  while (chroma > 0) {
    const rgb = oklchToLinear(l, chroma, h);
    if (rgb.every((v) => v >= -0.0005 && v <= 1.0005)) return rgb;
    chroma -= 0.002;
  }
  return oklchToLinear(l, 0, h);
}

/** WCAG relative luminance of an oklch color (gamut-mapped, clamped). */
export function relativeLuminance(color: Oklch): number {
  const [r, g, b] = gamutMap(color.l, color.c, color.h);
  const clamp = (v: number) => Math.min(Math.max(v, 0), 1);
  return 0.2126 * clamp(r) + 0.7152 * clamp(g) + 0.0722 * clamp(b);
}

/** The WCAG contrast ratio of two oklch colors (alpha ignored, as audited). */
export function contrastRatio(foreground: Oklch, background: Oklch): number {
  const y1 = relativeLuminance(foreground);
  const y2 = relativeLuminance(background);
  const hi = Math.max(y1, y2);
  const lo = Math.min(y1, y2);
  return (hi + 0.05) / (lo + 0.05);
}

/** The AA threshold every foreground pair must clear (themes.md §2). */
export const CONTRAST_TARGET = 4.5;
/** The guard's lightness ceiling (themes.md §3.1.1③). */
export const GUARD_L_CAP = 0.85;

/**
 * The deterministic contrast guard (themes.md §3.1.1③, pinned algorithm):
 * check the derived primary against the mode's ink constant; while the
 * ratio is below 4.5 raise the primary's L in +0.01 steps (dark ink means
 * higher L = more contrast) up to L=0.85; if the cap still fails, fall
 * back to the base preset's primary pair. Monotone, bounded, terminates.
 */
export function guardAccentPair(options: {
  primary: Oklch;
  /** The foreground to apply when the guard passes. */
  foreground: Oklch;
  /** The mode's ink constant the check runs against. */
  ink: Oklch;
  /** The base preset's primary pair (the safety fallback). */
  fallback: { primary: Oklch; foreground: Oklch };
}): { primary: Oklch; foreground: Oklch; lifted: boolean; fellBack: boolean } {
  let l = options.primary.l;
  let ratio = contrastRatio(options.ink, { ...options.primary, l });
  let lifted = false;
  while (ratio < CONTRAST_TARGET && l < GUARD_L_CAP) {
    l = Math.min(GUARD_L_CAP, Math.round((l + 0.01) * 100) / 100);
    lifted = true;
    ratio = contrastRatio(options.ink, { ...options.primary, l });
  }
  if (ratio >= CONTRAST_TARGET) {
    return {
      primary: { ...options.primary, l },
      foreground: options.foreground,
      lifted,
      fellBack: false,
    };
  }
  return {
    primary: options.fallback.primary,
    foreground: options.fallback.foreground,
    lifted: false,
    fellBack: true,
  };
}

// ---------------------------------------------------------------------------
// Custom themes: schema, sanitization, derivation (themes.md §3)
// ---------------------------------------------------------------------------

/** The density tiers (themes.md §3.1.1④; light/dark share the values). */
export const DENSITY_VALUES = ["compact", "comfortable", "spacious"] as const;
export type Density = (typeof DENSITY_VALUES)[number];

/** density -> layout numbers; governs custom overrides only (R2). */
export const DENSITY_LAYOUT: Record<
  Density,
  { cardPad: string; gridGap: string; cardMin: string }
> = {
  compact: { cardPad: "0.5rem", gridGap: "0.5rem", cardMin: "10rem" },
  comfortable: { cardPad: "0.5rem", gridGap: "0.75rem", cardMin: "11rem" },
  spacious: { cardPad: "0.75rem", gridGap: "1rem", cardMin: "13rem" },
};

/** The radius clamp bounds (themes.md §3.1). */
export const RADIUS_MIN_REM = 0.25;
export const RADIUS_MAX_REM = 1.5;

/** The overrides a custom theme may carry (all optional; merge fills gaps). */
export interface CustomThemeOverrides {
  mode?: ResolvedTheme;
  accentHue?: number;
  surfaceHue?: number;
  radius?: string;
  density?: Density;
  tokens?: Partial<Record<ColorToken, string>>;
}

/** One custom theme definition (themes.md §3.2, import/export isomorphic). */
export interface CustomTheme {
  schemaVersion: 1;
  id: string;
  name: string;
  base: PresetId;
  overrides: CustomThemeOverrides;
}

/** The 11 surface tokens surfaceHue rotates (themes.md §3.1.1②, exact list). */
export const SURFACE_TOKENS = [
  "--background",
  "--card",
  "--popover",
  "--secondary",
  "--muted",
  "--accent",
  "--border",
  "--input",
  "--sidebar",
  "--sidebar-accent",
  "--sidebar-border",
] as const satisfies readonly ColorToken[];

/** The foreground family that keeps its base hue (themes.md §3.1.1②). */
export const FOREGROUND_TOKENS = [
  "--foreground",
  "--card-foreground",
  "--popover-foreground",
  "--secondary-foreground",
  "--muted-foreground",
  "--accent-foreground",
  "--sidebar-foreground",
  "--sidebar-accent-foreground",
] as const satisfies readonly ColorToken[];

interface ModeLc {
  l: number;
  c: number;
  alpha?: number;
}

/**
 * The mode x token L/C constant table (themes.md §3.1.1③): light anchors
 * warm, dark anchors night. Cross-mode derivation takes L/C from here;
 * same-mode derivation keeps the base token's authored L/C.
 */
const MODE_SURFACE_LC: Record<ResolvedTheme, Record<(typeof SURFACE_TOKENS)[number], ModeLc>> = {
  light: {
    "--background": { l: 0.985, c: 0.006 },
    "--card": { l: 1, c: 0 },
    "--popover": { l: 1, c: 0 },
    "--secondary": { l: 0.96, c: 0.015 },
    "--muted": { l: 0.96, c: 0.012 },
    "--accent": { l: 0.94, c: 0.04 },
    "--border": { l: 0.92, c: 0.015 },
    "--input": { l: 0.92, c: 0.015 },
    "--sidebar": { l: 0.97, c: 0.012 },
    "--sidebar-accent": { l: 0.94, c: 0.035 },
    "--sidebar-border": { l: 0.92, c: 0.015 },
  },
  dark: {
    "--background": { l: 0.17, c: 0.02 },
    "--card": { l: 0.22, c: 0.02 },
    "--popover": { l: 0.24, c: 0.02 },
    "--secondary": { l: 0.27, c: 0.02 },
    "--muted": { l: 0.27, c: 0.02 },
    "--accent": { l: 0.3, c: 0.03 },
    "--border": { l: 1, c: 0, alpha: 10 },
    "--input": { l: 1, c: 0, alpha: 15 },
    "--sidebar": { l: 0.2, c: 0.02 },
    "--sidebar-accent": { l: 0.28, c: 0.025 },
    "--sidebar-border": { l: 1, c: 0, alpha: 10 },
  },
};

const MODE_FOREGROUND_LC: Record<ResolvedTheme, Record<string, ModeLc>> = {
  light: {
    "--foreground": { l: 0.25, c: 0.02 },
    "--card-foreground": { l: 0.25, c: 0.02 },
    "--popover-foreground": { l: 0.25, c: 0.02 },
    "--secondary-foreground": { l: 0.35, c: 0.03 },
    "--muted-foreground": { l: 0.52, c: 0.03 },
    "--accent-foreground": { l: 0.35, c: 0.05 },
    "--sidebar-foreground": { l: 0.3, c: 0.02 },
    "--sidebar-accent-foreground": { l: 0.35, c: 0.05 },
    "--primary-foreground": { l: 0.15, c: 0.03 },
    "--sidebar-primary-foreground": { l: 0.15, c: 0.03 },
    "--love-foreground": { l: 0.2, c: 0.04 },
    "--add-foreground": { l: 0.2, c: 0.04 },
  },
  dark: {
    "--foreground": { l: 0.95, c: 0.01 },
    "--card-foreground": { l: 0.95, c: 0.01 },
    "--popover-foreground": { l: 0.95, c: 0.01 },
    "--secondary-foreground": { l: 0.92, c: 0.01 },
    "--muted-foreground": { l: 0.7, c: 0.02 },
    "--accent-foreground": { l: 0.95, c: 0.01 },
    "--sidebar-foreground": { l: 0.92, c: 0.01 },
    "--sidebar-accent-foreground": { l: 0.95, c: 0.01 },
    "--primary-foreground": { l: 0.2, c: 0.03 },
    "--sidebar-primary-foreground": { l: 0.2, c: 0.03 },
    "--love-foreground": { l: 0.2, c: 0.04 },
    "--add-foreground": { l: 0.2, c: 0.04 },
  },
};

/** The mode's ink constant for the guard (light 0.15 / dark 0.2, C 0.03). */
export function modeInk(mode: ResolvedTheme, hue: number): Oklch {
  return { l: mode === "light" ? 0.15 : 0.2, c: 0.03, h: hue };
}

/** Hue normalization: out-of-range values wrap modulo 360 (themes.md §3.4). */
export function normalizeHue(value: number): number {
  return round4(((value % 360) + 360) % 360);
}

const HEX_PATTERN = /^#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/;
const COLOR_MIX_PATTERN = /^color-mix\(\s*in\s+([a-zA-Z0-9-]+)\s*,\s*(.+)\)$/is;
/** Injection shapes the whitelist refuses outright (themes.md §3.1). */
const FORBIDDEN_COLOR_PATTERN =
  /url\s*\(|expression\s*\(|javascript\s*:|var\s*\(|@import|[;{}<>\\]/i;

/** Split color-mix arguments on top-level commas (nested parens respected). */
function splitTopLevel(raw: string): string[] | null {
  const parts: string[] = [];
  let depth = 0;
  let current = "";
  for (const char of raw) {
    if (char === "(") depth += 1;
    if (char === ")") depth -= 1;
    if (depth < 0) return null;
    if (char === "," && depth === 0) {
      parts.push(current.trim());
      current = "";
    } else {
      current += char;
    }
  }
  if (depth !== 0) return null;
  parts.push(current.trim());
  return parts;
}

/**
 * The tokens-map color whitelist (themes.md §3.1): legal oklch(...) /
 * color-mix(...) / hex only. url(), expression(), var() and any non-color
 * string are refused — a dirty value drops that one token, never the theme.
 */
export function isLegalColorValue(value: unknown, depth = 0): boolean {
  if (typeof value !== "string" || depth > 3) return false;
  const trimmed = value.trim();
  if (trimmed.length === 0 || trimmed.length > 200) return false;
  if (FORBIDDEN_COLOR_PATTERN.test(trimmed)) return false;
  if (HEX_PATTERN.test(trimmed)) return true;
  if (parseOklch(trimmed) !== null) return true;
  const mix = COLOR_MIX_PATTERN.exec(trimmed);
  if (mix) {
    const args = splitTopLevel(mix[2]);
    if (args === null || args.length !== 2) return false;
    return args.every((arg) => {
      // An optional percentage after the color is part of color-mix syntax.
      const color = arg.replace(/\s+[0-9]*\.?[0-9]+%$/, "");
      return isLegalColorValue(color, depth + 1);
    });
  }
  return false;
}

const RADIUS_PATTERN = /^([0-9]*\.?[0-9]+)rem$/;

/** Clamp a rem radius into [0.25, 1.5]; null when it is not a rem number. */
export function clampRadius(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const match = RADIUS_PATTERN.exec(value.trim());
  if (!match) return null;
  const parsed = Number.parseFloat(match[1]);
  if (!Number.isFinite(parsed)) return null;
  const clamped = Math.min(RADIUS_MAX_REM, Math.max(RADIUS_MIN_REM, parsed));
  return `${round4(clamped)}rem`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Sanitize one overrides object (themes.md §3.4): every dirty field falls
 * back on its own — hues wrap or drop, radius clamps or drops, an illegal
 * density falls back to comfortable, an illegal mode to the base's mode,
 * and each illegal token value drops without touching its neighbors.
 */
export function sanitizeOverrides(raw: unknown): CustomThemeOverrides {
  if (!isRecord(raw)) return {};
  const out: CustomThemeOverrides = {};
  if (raw.mode === "light" || raw.mode === "dark") out.mode = raw.mode;
  for (const key of ["accentHue", "surfaceHue"] as const) {
    const value = raw[key];
    if (typeof value === "number" && Number.isFinite(value)) out[key] = normalizeHue(value);
  }
  const radius = clampRadius(raw.radius);
  if (radius !== null) out.radius = radius;
  if (
    typeof raw.density === "string" &&
    (DENSITY_VALUES as readonly string[]).includes(raw.density)
  ) {
    out.density = raw.density as Density;
  } else if ("density" in raw) {
    // Present but illegal: the spec's fallback is comfortable (§3.4).
    out.density = "comfortable";
  }
  if (isRecord(raw.tokens)) {
    const tokens: Partial<Record<ColorToken, string>> = {};
    for (const [key, value] of Object.entries(raw.tokens)) {
      if ((COLOR_TOKENS as readonly string[]).includes(key) && isLegalColorValue(value)) {
        tokens[key as ColorToken] = (value as string).trim();
      }
    }
    if (Object.keys(tokens).length > 0) out.tokens = tokens;
  }
  return out;
}

/**
 * Sanitize one custom-theme definition. A non-object (corrupt JSON, an
 * array, a scalar) answers null — the caller falls back to the default
 * preset. An object always lands on a usable theme: a missing/illegal
 * base falls back to warm, missing overrides mean the pure preset, and
 * an unsupported schemaVersion is read as v1 (themes.md §3.4).
 */
export function sanitizeCustomTheme(input: unknown): CustomTheme | null {
  if (!isRecord(input)) return null;
  const id =
    typeof input.id === "string" && isValidCustomId(input.id.trim()) ? input.id.trim() : "";
  const name = typeof input.name === "string" ? input.name.trim().slice(0, 40) : "";
  const base = isPresetId(input.base) ? input.base : "warm";
  return { schemaVersion: 1, id, name, base, overrides: sanitizeOverrides(input.overrides) };
}

/** The full derivation output: every color token resolved + layout values. */
export interface DerivedTheme {
  base: PresetId;
  mode: ResolvedTheme;
  tokens: Record<ColorToken, string>;
  layout: LayoutValues;
}

/**
 * The derivation engine (themes.md §3.1.1, mechanical):
 * preset complete table -> override derivation -> per-token overrides.
 * ① accentHue replaces the accent family's hue (L/C stay the base
 *   primary's); primary/ring/sidebar-primary/sidebar-ring move together,
 *   chart-1 does not. The contrast guard then pins the primary pair.
 * ② surfaceHue rotates exactly the 11 surface tokens; foregrounds and
 *   semantic action colors keep their hue (readability / semantic anchors).
 * ③ Cross-mode: surface + foreground L/C come from the mode constant
 *   table; the accent family's L/C still come from the base primary.
 * ④ density drives card-pad/grid-gap/card-min for custom overrides only.
 * Missing fields always fall back to the preset — no undefined token.
 */
export function deriveCustomTheme(baseId: PresetId, overrides: CustomThemeOverrides): DerivedTheme {
  const preset = PRESETS[baseId];
  const mode: ResolvedTheme =
    overrides.mode === "light" || overrides.mode === "dark" ? overrides.mode : preset.mode;
  const crossMode = mode !== preset.mode;

  // Start from the complete preset table (the merge floor).
  const tokens = {} as Record<ColorToken, string>;
  for (const token of COLOR_TOKENS) tokens[token] = oklchToString(preset.colors[token]);

  // ① The accent family: base primary L/C, rotated hue, guarded pair.
  const basePrimary = preset.colors["--primary"];
  const basePrimaryForeground = preset.colors["--primary-foreground"];
  const accentHue = overrides.accentHue ?? basePrimary.h;
  const ink = modeInk(mode, basePrimaryForeground.h);
  const intendedForeground = crossMode ? ink : basePrimaryForeground;
  const guarded = guardAccentPair({
    primary: { l: basePrimary.l, c: basePrimary.c, h: accentHue },
    foreground: intendedForeground,
    ink,
    fallback: { primary: basePrimary, foreground: basePrimaryForeground },
  });
  const accentValue = oklchToString(guarded.primary);
  tokens["--primary"] = accentValue;
  tokens["--ring"] = accentValue;
  tokens["--sidebar-primary"] = accentValue;
  tokens["--sidebar-ring"] = accentValue;
  const accentForegroundValue = oklchToString(guarded.foreground);
  tokens["--primary-foreground"] = accentForegroundValue;
  tokens["--sidebar-primary-foreground"] = accentForegroundValue;

  // ② + ③ The surface family: mode-table L/C when crossing modes, the
  // base token's authored L/C otherwise; hue = surfaceHue or the base hue.
  for (const token of SURFACE_TOKENS) {
    const baseColor = preset.colors[token];
    const lc = crossMode ? MODE_SURFACE_LC[mode][token] : baseColor;
    const hue = overrides.surfaceHue ?? baseColor.h;
    const alpha = crossMode ? MODE_SURFACE_LC[mode][token].alpha : baseColor.alpha;
    tokens[token] = oklchToString({
      l: lc.l,
      c: lc.c,
      h: hue,
      ...(alpha === undefined ? {} : { alpha }),
    });
  }

  // ③ The foreground family keeps its base hue; cross-mode L/C from the table.
  if (crossMode) {
    for (const token of FOREGROUND_TOKENS) {
      const lc = MODE_FOREGROUND_LC[mode][token];
      tokens[token] = oklchToString({ l: lc.l, c: lc.c, h: preset.colors[token].h });
    }
    for (const token of ["--love-foreground", "--add-foreground"] as const) {
      const lc = MODE_FOREGROUND_LC[mode][token];
      tokens[token] = oklchToString({ l: lc.l, c: lc.c, h: preset.colors[token].h });
    }
  }

  // The per-token overrides win last (already whitelist-validated).
  if (overrides.tokens) {
    for (const [token, value] of Object.entries(overrides.tokens)) {
      if ((COLOR_TOKENS as readonly string[]).includes(token) && isLegalColorValue(value)) {
        tokens[token as ColorToken] = value;
      }
    }
  }

  // ④ Layout: radius clamp/fallback, density table for overrides only.
  const layout: LayoutValues = { ...preset.layout };
  if (overrides.radius !== undefined) layout["--radius"] = overrides.radius;
  if (overrides.density !== undefined) {
    const density = DENSITY_LAYOUT[overrides.density];
    layout["--card-pad"] = density.cardPad;
    layout["--grid-gap"] = density.gridGap;
    layout["--card-min"] = density.cardMin;
  }

  return { base: baseId, mode, tokens, layout };
}

// ---------------------------------------------------------------------------
// Resolution and application (class/attribute strategy, no render gap)
// ---------------------------------------------------------------------------

/** Everything the document needs to show one preference. */
export interface ResolvedThemeState {
  preference: ThemePreference;
  /** The preset whose CSS table backs the document (custom: its base). */
  base: PresetId;
  /** The chrome mode (light/dark) the window sync receives. */
  mode: ResolvedTheme;
  custom: CustomTheme | null;
  /** Custom: the full resolved palette for inline variables; preset: null. */
  tokens: Record<ColorToken, string> | null;
  /** Custom: the resolved layout values; preset: null (CSS owns them). */
  layout: LayoutValues | null;
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** The OS color preference; light when matchMedia is unavailable (SSR). */
export function resolveSystemTheme(): ResolvedTheme {
  if (typeof window === "undefined" || !window.matchMedia) return "light";
  return window.matchMedia(SYSTEM_DARK_QUERY).matches ? "dark" : "light";
}

function presetState(preference: ThemePreference, base: PresetId): ResolvedThemeState {
  return { preference, base, mode: PRESETS[base].mode, custom: null, tokens: null, layout: null };
}

/**
 * Resolve one preference against the custom-theme map (pure). `system`
 * anchors on warm/night; a dangling or corrupt custom reference falls
 * back to warm (themes.md §4.2) — never to an undefined theme.
 */
export function resolveThemeState(
  preference: ThemePreference,
  customs: Record<string, CustomTheme>,
): ResolvedThemeState {
  if (preference === "system") {
    return presetState(preference, resolveSystemTheme() === "dark" ? "night" : "warm");
  }
  if (isPresetId(preference)) return presetState(preference, preference);
  const id = preference.slice("custom:".length);
  const theme = customs[id];
  if (!theme) return presetState(preference, "warm");
  const derived = deriveCustomTheme(theme.base, theme.overrides);
  return {
    preference,
    base: theme.base,
    mode: derived.mode,
    custom: theme,
    tokens: derived.tokens,
    layout: derived.layout,
  };
}

/** Every inline variable the engine owns (cleared on each application). */
const ENGINE_VARIABLES: readonly string[] = [...COLOR_TOKENS, ...LAYOUT_TOKENS];

/**
 * Write one resolved state onto <html>: data-theme (the preset table),
 * the .dark variant class, and — for custom themes — the resolved palette
 * and layout as inline variables. Synchronous: no React render in between.
 */
export function applyThemeState(state: ResolvedThemeState): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  root.dataset.theme = state.base;
  root.classList.toggle("dark", state.mode === "dark");
  for (const name of ENGINE_VARIABLES) root.style.removeProperty(name);
  if (state.tokens) {
    for (const [name, value] of Object.entries(state.tokens)) root.style.setProperty(name, value);
  }
  if (state.layout) {
    for (const [name, value] of Object.entries(state.layout)) root.style.setProperty(name, value);
  }
}

/** The reduced-motion resolution: on kills, off keeps, system follows OS. */
export function resolveReduceMotion(preference: ReduceMotionPreference): boolean {
  if (preference === "on") return true;
  if (preference === "off") return false;
  if (typeof window === "undefined" || !window.matchMedia) return false;
  return window.matchMedia(REDUCED_MOTION_QUERY).matches;
}

/** Write the resolved reduced-motion flag (channel B) onto <html>. */
export function applyReduceMotion(reduced: boolean): void {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.reducedMotion = reduced ? "true" : "false";
}

// ---------------------------------------------------------------------------
// Native vibrancy (M7 T7.3): the frontend half of the three-state machine
// (docs/explanation/vibrancy-design.md §4). The Rust side owns the material
// decision (capability gate + apply-and-fallback); this half mirrors the
// preference, dispatches the sync at the theme pipeline's application points,
// and writes html[data-vibrancy] so the token block follows the real state.
// ---------------------------------------------------------------------------

export function isVibrancyPreference(value: unknown): value is VibrancyPreference {
  return typeof value === "string" && (VIBRANCY_VALUES as readonly string[]).includes(value);
}

/** The OS reduced-transparency channel; false when matchMedia is unavailable (SSR). */
export function resolveReducedTransparency(): boolean {
  if (typeof window === "undefined" || !window.matchMedia) return false;
  return window.matchMedia(REDUCED_TRANSPARENCY_QUERY).matches;
}

/** Write the reported material state onto <html> (the token block's selector). */
export function applyVibrancyState(view: VibrancyStateView): void {
  vibrancyState = view.state;
  if (typeof document === "undefined") return;
  document.documentElement.dataset.vibrancy = view.state;
}

/**
 * Dispatch one vibrancy sync with the current preference mirror and the
 * resolved chrome mode (the sync_window_theme contract: the frontend passes
 * resolved values; the toggle applies first, persists warn-only after).
 * Error-silent by contract — a window-API hiccup never rolls the UI back;
 * the CSS chrome stands until a later sync corrects it.
 */
async function syncVibrancyNow(mode: "light" | "dark" | "system"): Promise<VibrancyStateView | null> {
  if (!hasTauriBridge()) return null;
  try {
    const view = await invoke<VibrancyStateView>("sync_vibrancy", {
      mode,
      enabled: vibrancyPreference === "on",
      reducedTransparency: resolveReducedTransparency(),
    });
    applyVibrancyState(view);
    return view;
  } catch (error) {
    console.warn("theme: the vibrancy sync failed; the CSS chrome stands", error);
    return null;
  }
}

/** Re-sync the material (the OS reduced-transparency change lane). */
export async function refreshVibrancy(): Promise<void> {
  await syncVibrancyNow(chromePreferenceOf(getThemeState()));
}

/**
 * Switches the native-vibrancy toggle: applies immediately through the sync
 * (the Rust machine clears/applies the material), then persists warn-only —
 * the setTheme stance (a persistence failure never rolls the UI back).
 */
export async function setVibrancyEnabled(enabled: boolean): Promise<void> {
  vibrancyPreference = enabled ? "on" : "off";
  await syncVibrancyNow(chromePreferenceOf(getThemeState()));
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: VIBRANCY_SETTING_KEY, value: vibrancyPreference });
  } catch (error) {
    console.warn("theme: could not persist the vibrancy preference", error);
  }
}

// ---------------------------------------------------------------------------
// Module state + the persistence pipeline (semantics preserved from T 0.6)
// ---------------------------------------------------------------------------

let currentPreference: ThemePreference = DEFAULT_THEME;
let customThemes: Record<string, CustomTheme> = {};
let reduceMotionPreference: ReduceMotionPreference = DEFAULT_REDUCE_MOTION;
let vibrancyPreference: VibrancyPreference = DEFAULT_VIBRANCY;
let vibrancyState: VibrancyState = "css";

export function getVibrancyPreference(): VibrancyPreference {
  return vibrancyPreference;
}

/** The last material state the Rust machine reported (css before the first sync). */
export function getVibrancyState(): VibrancyState {
  return vibrancyState;
}

export function getCurrentTheme(): ThemePreference {
  return currentPreference;
}

export function getCustomThemes(): readonly CustomTheme[] {
  return Object.values(customThemes);
}

export function getCustomTheme(id: string): CustomTheme | null {
  return customThemes[id] ?? null;
}

export function getReduceMotionPreference(): ReduceMotionPreference {
  return reduceMotionPreference;
}

/** The current preference resolved against the live custom map. */
export function getThemeState(): ResolvedThemeState {
  return resolveThemeState(currentPreference, customThemes);
}

/** The concrete chrome mode currently applied (provider compatibility). */
export function resolveTheme(preference: ThemePreference): ResolvedTheme {
  return resolveThemeState(preference, customThemes).mode;
}

/**
 * Mirrors the applied theme onto the native window chrome (T U.8):
 * `sync_window_theme` receives the resolved light/dark mode, or `system`
 * while the preference follows the OS (themes.md §4.3). Error-silent by
 * contract — a window-API hiccup never rolls the UI back.
 */
async function syncWindowTheme(preference: "light" | "dark" | "system"): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("sync_window_theme", { preference });
  } catch (error) {
    console.warn("theme: the window chrome sync failed", error);
  }
}

/** The chrome preference for a resolved state: system stays un-forced. */
function chromePreferenceOf(state: ResolvedThemeState): "light" | "dark" | "system" {
  return state.preference === "system" ? "system" : state.mode;
}

/** Apply the current preference + reduced motion, then sync the chrome. */
function applyCurrentTheme(): void {
  const state = getThemeState();
  applyThemeState(state);
  applyReduceMotion(resolveReduceMotion(reduceMotionPreference));
  void syncWindowTheme(chromePreferenceOf(state));
}

/** Parse the persisted custom map; every entry sanitized, dirt dropped. */
function parseCustomThemesMap(stored: unknown): Record<string, CustomTheme> {
  let raw: unknown = stored;
  if (typeof stored === "string") {
    try {
      raw = JSON.parse(stored);
    } catch (error) {
      console.warn("theme: the persisted custom themes are corrupt, keeping none", error);
      return {};
    }
  }
  if (!isRecord(raw)) return {};
  const map: Record<string, CustomTheme> = {};
  for (const [key, value] of Object.entries(raw)) {
    const clean = sanitizeCustomTheme(value);
    if (!clean) {
      console.warn("theme: dropped an unusable custom theme entry", key);
      continue;
    }
    const id = isValidCustomId(key) ? key : clean.id;
    if (!id) continue;
    map[id] = { ...clean, id };
  }
  return map;
}

/**
 * Applies the theme persisted in the settings table (boot, before the
 * first React render — main.tsx). Reads ui.theme (with the legacy
 * read-time mapping), ui.theme.custom and ui.reduceMotion; a read failure
 * keeps the defaults. Outside the Tauri shell (plain browser preview)
 * there is no settings store: the defaults stand.
 */
export async function applyPersistedTheme(): Promise<void> {
  if (hasTauriBridge()) {
    let stored: unknown;
    try {
      stored = await invoke<string | null>("get_setting", { key: THEME_SETTING_KEY });
    } catch (error) {
      console.warn("theme: could not read the persisted theme, keeping the default", error);
    }
    const normalized = normalizeThemePreference(stored);
    if (normalized !== null) currentPreference = normalized;

    let storedCustom: unknown;
    try {
      storedCustom = await invoke<string | null>("get_setting", { key: CUSTOM_THEMES_SETTING_KEY });
    } catch (error) {
      console.warn("theme: could not read the custom themes, keeping none", error);
    }
    customThemes = parseCustomThemesMap(storedCustom);

    let storedMotion: unknown;
    try {
      storedMotion = await invoke<string | null>("get_setting", { key: REDUCE_MOTION_SETTING_KEY });
    } catch (error) {
      console.warn(
        "theme: could not read the reduced-motion preference, keeping the default",
        error,
      );
    }
    if (isReduceMotionPreference(storedMotion)) reduceMotionPreference = storedMotion;

    let storedVibrancy: unknown;
    try {
      storedVibrancy = await invoke<string | null>("get_setting", { key: VIBRANCY_SETTING_KEY });
    } catch (error) {
      console.warn(
        "theme: could not read the vibrancy preference, keeping the default",
        error,
      );
    }
    if (isVibrancyPreference(storedVibrancy)) vibrancyPreference = storedVibrancy;
    else if (storedVibrancy !== null && storedVibrancy !== undefined) {
      // A present-but-illegal row degrades to off — the SAME stance as the
      // Rust boot resolver (resolve_enabled), so the first sync cannot
      // re-enable what the boot degraded. A missing row keeps the default on.
      console.warn("theme: hostile ui.vibrancy row; degrading to the CSS chrome");
      vibrancyPreference = "off";
    }
  }
  applyCurrentTheme();
  // M7 T7.3 boot (design §4.2): the material sync is AWAITED before the first
  // React render (main.tsx awaits this function), so html[data-vibrancy] is
  // in place before the first content frame — the anti-flash contract. The
  // Rust boot init already applied the material while the window was hidden;
  // this sync re-applies with the resolved mode + the OS transparency signal.
  await syncVibrancyNow(chromePreferenceOf(getThemeState()));
}

/**
 * Switches the theme immediately, then persists the choice. The document
 * write is synchronous (no React render in between); the settings write
 * happens afterwards and a failure only warns — never rolls the UI back.
 */
export async function setTheme(preference: ThemePreference): Promise<void> {
  currentPreference = preference;
  const state = getThemeState();
  applyThemeState(state);
  void syncWindowTheme(chromePreferenceOf(state));
  void syncVibrancyNow(chromePreferenceOf(state));
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: THEME_SETTING_KEY, value: preference });
  } catch (error) {
    console.warn("theme: could not persist the theme choice", error);
  }
}

/**
 * Re-resolves the OS theme while the preference is "system" (matchMedia
 * change events). The chrome is re-synced un-forced (`system`); a custom
 * or pinned preset is never overwritten by an OS change.
 */
export function refreshSystemTheme(): ResolvedTheme {
  const resolved = resolveSystemTheme();
  if (currentPreference === "system") {
    const state = getThemeState();
    applyThemeState(state);
    void syncWindowTheme(chromePreferenceOf(state));
    void syncVibrancyNow(chromePreferenceOf(state));
  }
  return resolved;
}

/** Re-resolve the OS reduced-motion channel while the preference is system. */
export function refreshReduceMotion(): boolean {
  const reduced = resolveReduceMotion(reduceMotionPreference);
  if (reduceMotionPreference === "system") applyReduceMotion(reduced);
  return reduced;
}

/** Persist the custom map (warn-only: a failed write never rolls back). */
async function persistCustomThemes(): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", {
      key: CUSTOM_THEMES_SETTING_KEY,
      value: JSON.stringify(customThemes),
    });
  } catch (error) {
    console.warn("theme: could not persist the custom themes", error);
  }
}

/**
 * Stores one custom theme (sanitized first) and persists the map. When
 * the stored theme is the active one, the document re-applies immediately.
 * Returns the stored definition, or null when the input was unusable.
 */
export function saveCustomTheme(input: unknown): CustomTheme | null {
  const clean = sanitizeCustomTheme(input);
  if (!clean || !clean.id) {
    console.warn("theme: refused a custom theme without a usable id");
    return null;
  }
  customThemes = { ...customThemes, [clean.id]: clean };
  if (currentPreference === `custom:${clean.id}`) {
    const state = getThemeState();
    applyThemeState(state);
    void syncWindowTheme(chromePreferenceOf(state));
    void syncVibrancyNow(chromePreferenceOf(state));
  }
  void persistCustomThemes();
  return clean;
}

/**
 * Removes one custom theme. When it was active, the preference falls back
 * to its base preset (themes.md §4.2's fallback lane) and persists.
 */
export function deleteCustomTheme(id: string): boolean {
  const existing = customThemes[id];
  if (!existing) return false;
  customThemes = Object.fromEntries(Object.entries(customThemes).filter(([key]) => key !== id));
  if (currentPreference === `custom:${id}`) {
    currentPreference = existing.base;
    const state = getThemeState();
    applyThemeState(state);
    void syncWindowTheme(chromePreferenceOf(state));
    void syncVibrancyNow(chromePreferenceOf(state));
    if (hasTauriBridge()) {
      invoke("set_setting", { key: THEME_SETTING_KEY, value: currentPreference }).catch(
        (error: unknown) => {
          console.warn("theme: could not persist the theme fallback", error);
        },
      );
    }
  }
  void persistCustomThemes();
  return true;
}

/** The first free deterministic id for a new/imported custom theme. */
export function nextCustomThemeId(): string {
  for (let n = 1; ; n += 1) {
    const id = `custom-${n}`;
    if (!customThemes[id]) return id;
  }
}

/** Why an import could not produce a theme (stable code -> locale copy). */
export type ThemeImportError = "corrupt_json";

export type ThemeImportResult =
  { ok: true; theme: CustomTheme } | { ok: false; error: ThemeImportError };

/**
 * Imports one JSON definition (themes.md §3.2 shape). Corrupt JSON / a
 * non-object is refused with a stable code; everything else sanitizes
 * into a usable theme (§3.4 — a dirty field only affects itself). An
 * existing id updates that theme; a missing id gets a deterministic one.
 */
export function importCustomThemeJSON(text: string): ThemeImportResult {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { ok: false, error: "corrupt_json" };
  }
  const clean = sanitizeCustomTheme(parsed);
  if (!clean) return { ok: false, error: "corrupt_json" };
  const theme: CustomTheme = { ...clean, id: clean.id || nextCustomThemeId() };
  const stored = saveCustomTheme(theme);
  if (!stored) return { ok: false, error: "corrupt_json" };
  return { ok: true, theme: stored };
}

/** Exports one custom theme as the §3.2 JSON shape (import isomorphic). */
export function exportCustomThemeJSON(id: string): string | null {
  const theme = customThemes[id];
  return theme ? JSON.stringify(theme, null, 2) : null;
}

/**
 * Switches the reduced-motion preference: applies immediately (the html
 * attribute), then persists warn-only — the same stance as setTheme.
 */
export async function setReduceMotion(preference: ReduceMotionPreference): Promise<void> {
  reduceMotionPreference = isReduceMotionPreference(preference)
    ? preference
    : DEFAULT_REDUCE_MOTION;
  applyReduceMotion(resolveReduceMotion(reduceMotionPreference));
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting", { key: REDUCE_MOTION_SETTING_KEY, value: reduceMotionPreference });
  } catch (error) {
    console.warn("theme: could not persist the reduced-motion preference", error);
  }
}
