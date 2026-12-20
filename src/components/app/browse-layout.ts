/**
 * The browse grid's token-driven metrics (M6 T6.5 A2): the column count
 * derives from the theme's layout tokens (--card-min / --grid-gap), not
 * from authored pixel constants — warm's 11rem grid, night's 13rem poster
 * wall and the compact breakpoint all fall out of the same math. Pure,
 * table-tested beside this module.
 */

/** The grid's column ceiling (the old browse's own cap, kept). */
export const GRID_MAX_COLUMNS = 8;

/**
 * Resolve one layout length to pixels: rem against the root font size,
 * % against the container width, px as-is. Anything else (none, auto,
 * garbage) answers null — the caller keeps its fallback. Pure.
 */
export function layoutLengthPx(
  value: string,
  rootFontPx: number,
  containerPx: number,
): number | null {
  const trimmed = value.trim();
  const rem = /^(-?[\d.]+)rem$/.exec(trimmed);
  if (rem) return Number(rem[1]) * rootFontPx;
  const px = /^(-?[\d.]+)px$/.exec(trimmed);
  if (px) return Number(px[1]);
  const pct = /^(-?[\d.]+)%$/.exec(trimmed);
  if (pct) return (Number(pct[1]) / 100) * containerPx;
  return null;
}

/**
 * The auto-fill column count of a min-width grid: how many card-min
 * columns fit the viewport with the grid gap between them. At least one
 * column, at most GRID_MAX_COLUMNS; a non-positive floor answers one.
 * Pure.
 */
export function gridColumnsOf(widthPx: number, cardMinPx: number, gapPx: number): number {
  if (cardMinPx <= 0) return 1;
  const gap = Math.max(0, gapPx);
  const fit = Math.floor((widthPx + gap) / (cardMinPx + gap));
  return Math.max(1, Math.min(GRID_MAX_COLUMNS, fit));
}

/**
 * The hover action layer's mount decision (PB-4): the organize actions
 * exist in the DOM only while the card is hovered or carries keyboard
 * focus — and never in the multi-select mode (the whole card is the
 * selection toggle there). Pure.
 */
export function cardActionsVisible(
  hovered: boolean,
  focusWithin: boolean,
  selecting: boolean,
): boolean {
  return !selecting && (hovered || focusWithin);
}

/**
 * The sidebar-aware card floor (M6 T6.5 fix round, P2-1 — the L4 walk's
 * documented intent in token form): with the groups pane open the result
 * column is narrower, so the grid reads the theme's --card-min-narrow
 * instead of --card-min and the default window keeps its three columns.
 * Pure.
 */
export function effectiveCardMinPx(
  normalPx: number,
  narrowPx: number,
  groupsPaneOpen: boolean,
): number {
  return groupsPaneOpen ? narrowPx : normalPx;
}
