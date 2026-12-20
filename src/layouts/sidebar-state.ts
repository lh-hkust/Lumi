import type { PresetId } from "@/theme";

/**
 * The nav rail's collapse decision (M6 T6.5 A1, multiplatform.md §2):
 * pure state, table-tested beside this module.
 *
 * - The compact breakpoint (<900px) collapses the rail to the 4rem icon
 *   form on every theme — the window simply has no room for labels.
 * - Night additionally offers a user toggle (themes.md §1: the cinema
 *   theme's collapsible sidebar); the other presets keep the rail open
 *   on standard+ widths.
 *
 * The width itself is never computed here: the document attribute
 * `data-sidebar="collapsed"` overrides the single width token
 * `--sidebar-w` (themes.md §2.4 P1-1), and the existing `w-sidebar`
 * utility follows through the `--spacing-sidebar` alias.
 */

/** Below this viewport width the rail is always the icon form. */
export const COMPACT_MAX_WIDTH_PX = 899;

/** The media query the layout listens to (the compact breakpoint). */
export const COMPACT_MEDIA_QUERY = `(max-width: ${COMPACT_MAX_WIDTH_PX}px)`;

export interface SidebarState {
  /** The rail renders icon-only at 4rem. */
  collapsed: boolean;
  /** The collapse/expand toggle is offered (night, non-compact only). */
  canToggle: boolean;
}

/**
 * Resolve the rail state. `compact` is the breakpoint match; the user's
 * toggle only has meaning on night and never fights the breakpoint.
 */
export function resolveSidebarState(
  preset: PresetId,
  compact: boolean,
  userCollapsed: boolean,
): SidebarState {
  if (compact) return { collapsed: true, canToggle: false };
  if (preset === "night") return { collapsed: userCollapsed, canToggle: true };
  return { collapsed: false, canToggle: false };
}