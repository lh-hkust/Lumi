/**
 * The viewport tier ladder (Phase 6 T 6.1, multiplatform.md §2 + §3):
 * the PC breakpoint family (compact / standard / wide / ultrawide /
 * large) extended downward with the phone tier. Pure, table-tested
 * beside this module; the boundaries are the single source the media
 * queries derive from — no scattered pixel constants.
 *
 * - The tier is a *decision input* (A1): the layout consequences —
 *   the rail collapse below 900px (sidebar-state.ts), the grid columns
 *   (browse-layout.ts, token-driven math) — consume their own pure
 *   modules; this ladder answers "which tier is this viewport".
 * - Boundary values follow multiplatform.md §2's authored table:
 *   compact <900, standard 900–1279, wide 1280–1439, ultrawide
 *   1440–1919, large ≥1920 — plus the phone tier <600 (§3, the
 *   candidate value this task lands).
 * - Tablet portrait (~768–834px) falls into the compact tier: the
 *   stream theme's 600px column and the warm grid's token math adapt
 *   it without a dedicated tier (multiplatform.md §3's "naturally
 *   fits" ruling).
 */

/** Below this viewport width the layout is the phone tier (<600px). */
export const MOBILE_MAX_WIDTH_PX = 599;

/** The media query the phone tier listens to (the <600px line). */
export const MOBILE_MEDIA_QUERY = `(max-width: ${MOBILE_MAX_WIDTH_PX}px)`;

/** The compact tier's ceiling — re-exports sidebar-state's authority. */
import { COMPACT_MAX_WIDTH_PX, COMPACT_MEDIA_QUERY } from "@/layouts/sidebar-state";
export { COMPACT_MAX_WIDTH_PX, COMPACT_MEDIA_QUERY };

/** The remaining PC tier boundaries (multiplatform.md §2). */
export const STANDARD_MAX_WIDTH_PX = 1279;
export const WIDE_MAX_WIDTH_PX = 1439;
export const ULTRAWIDE_MAX_WIDTH_PX = 1919;

/** The tier names, phone to large. */
export type ViewportTier =
  | "mobile"
  | "compact"
  | "standard"
  | "wide"
  | "ultrawide"
  | "large";

/**
 * The authored tier ladder, phone-first. Each row's `maxWidth` is the
 * inclusive upper bound of its tier; the last tier is unbounded.
 */
export const VIEWPORT_TIERS: readonly { tier: ViewportTier; maxWidth: number | null }[] = [
  { tier: "mobile", maxWidth: MOBILE_MAX_WIDTH_PX },
  { tier: "compact", maxWidth: COMPACT_MAX_WIDTH_PX },
  { tier: "standard", maxWidth: STANDARD_MAX_WIDTH_PX },
  { tier: "wide", maxWidth: WIDE_MAX_WIDTH_PX },
  { tier: "ultrawide", maxWidth: ULTRAWIDE_MAX_WIDTH_PX },
  { tier: "large", maxWidth: null },
];

/**
 * Resolve the viewport tier of a CSS pixel width. Pure: the first
 * ladder row whose bound covers the width; anything at or above the
 * ultrawide ceiling is the unbounded large tier.
 */
export function resolveViewportTier(widthPx: number): ViewportTier {
  for (const row of VIEWPORT_TIERS) {
    if (row.maxWidth === null || widthPx <= row.maxWidth) return row.tier;
  }
  return "large";
}

/**
 * The touch tokens (multiplatform.md §3): the minimum hit target
 * (≥2.75rem, the 44px equivalence) and the bottom tab bar's height.
 * The CSS side carries the same values as custom properties
 * (`--touch-target-min`, `--tabbar-h` in index.css) — the parity test
 * beside this module binds the two so neither can drift.
 */
export const TOUCH_TARGET_MIN_REM = "2.75rem";
export const TABBAR_H_REM = "3.5rem";
