/**
 * The virtual-list core (T 2.8 / FR-LB-04-N1, IA-03): the pure
 * windowing math of a variable-height, windowed-rendered list.
 *
 * The React side (`components/library-browser.tsx`) owns the scroll
 * container, the rAF-throttled scroll handler, and the ResizeObserver
 * that measures rendered rows; this module owns the numbers — the
 * height model (per-item heights, measured or estimated, with prefix
 * offsets) and the visible-window computation. Pure and synchronous so
 * the render-count budget is testable without a DOM: the window IS the
 * render count (only `[start, end)` rows are ever mounted), and scroll
 * updates change row positions, never the row contents of rows that
 * stay mounted.
 *
 * Why hand-rolled (the deliberate trade-off the task anticipated):
 * TanStack Virtual is the recommended implementation but not in the
 * offline `node_modules` (pnpm 11 cannot reach the intranet registry),
 * so this is the self-built replacement — the same windowing +
 * measurement contract, ~150 lines, no dependency. The performance
 * indicators stay: 1000 rows render a bounded window (≤ ~2 viewports +
 * overscan), and measured heights adjust offsets locally without
 * re-measuring anything else.
 */

/** The rendered index range `[start, end)` — the mount set. */
export interface VirtualWindow {
  /** The first rendered index (inclusive). */
  start: number;
  /** The last rendered index (exclusive). */
  end: number;
}

/** The height model: per-item heights (measured or estimated) and the
 * prefix offsets derived from them. Mutated only through this module's
 * functions, which keep `offsets` consistent with `heights`. */
export interface HeightModel {
  /** The item count the model currently covers. */
  count: number;
  /** Per-item heights; `measured[i]` says which are real. */
  readonly heights: number[];
  /** Which heights were measured (vs. the estimate). */
  readonly measured: boolean[];
  /** The estimate used for unmeasured items. */
  estimated: number;
  /** `offsets[i]` = top of item i; `offsets[count]` = total height. */
  readonly offsets: number[];
}

/** Builds a model over `count` items, all at the estimate. */
export function createHeightModel(count: number, estimated: number): HeightModel {
  const heights = new Array<number>(count).fill(estimated);
  const measured = new Array<boolean>(count).fill(false);
  const offsets = prefixOffsets(heights);
  return { count, heights, measured, estimated, offsets };
}

/** Re-covers `count` items: measured heights survive, new items get the
 * (possibly updated) estimate. Rows keyed by index keep their measured
 * height across a pagination append (the appended tail starts fresh). */
export function resizeHeightModel(
  model: HeightModel,
  count: number,
  estimated: number,
): HeightModel {
  const heights = new Array<number>(count);
  const measured = new Array<boolean>(count).fill(false);
  for (let index = 0; index < count; index += 1) {
    if (index < model.count && model.measured[index]) {
      heights[index] = model.heights[index]!;
      measured[index] = true;
    } else {
      heights[index] = estimated;
    }
  }
  return { count, heights, measured, estimated, offsets: prefixOffsets(heights) };
}

/** Records one row's measured height; returns whether it changed (the
 * caller re-renders only then). Offsets after the row shift locally —
 * nothing else is re-measured or recomputed beyond the suffix sums. */
export function setMeasuredHeight(model: HeightModel, index: number, height: number): boolean {
  if (index < 0 || index >= model.count) return false;
  const rounded = Math.ceil(height);
  if (model.measured[index] && model.heights[index] === rounded) return false;
  model.heights[index] = rounded;
  model.measured[index] = true;
  recomputeOffsetsFrom(model, index);
  return true;
}

/** The total scrollable height (`offsets[count]`). */
export function totalHeight(model: HeightModel): number {
  return model.offsets[model.count] ?? 0;
}

/** The top offset of item `index` (0 when out of range). */
export function offsetY(model: HeightModel, index: number): number {
  if (index < 0 || index > model.count) return 0;
  return model.offsets[index] ?? 0;
}

/**
 * The window of rows a viewport at `scrollTop`..`scrollTop+viewport`
 * must mount, expanded by `overscan` rows on both sides. `[start, end)`
 * — an empty model answers `{start: 0, end: 0}`.
 *
 * A non-positive viewport (the container not measured yet) answers the
 * top window at the overscan depth: something renders on first paint.
 */
export function visibleWindow(
  model: HeightModel,
  scrollTop: number,
  viewport: number,
  overscan: number,
): VirtualWindow {
  if (model.count <= 0) return { start: 0, end: 0 };
  if (viewport <= 0) {
    return { start: 0, end: Math.min(model.count, overscan + 1) };
  }
  const top = Math.max(0, scrollTop);
  // The first row whose bottom edge crosses the viewport's top.
  let start = findLastAtOrBefore(model, top) + 1;
  // The first row whose top edge reaches the viewport's bottom.
  let end = findLastAtOrBefore(model, top + viewport) + 1;
  start = Math.max(0, start - Math.max(0, overscan));
  end = Math.min(model.count, end + Math.max(0, overscan));
  if (end <= start) {
    // Scrolled at (or past) the very bottom: the last row still
    // renders — an empty window would blank the viewport's tail.
    start = Math.min(start, model.count - 1);
    end = model.count;
  }
  return { start, end };
}

/** The largest index whose offset is <= `position` (−1 before item 0). */
function findLastAtOrBefore(model: HeightModel, position: number): number {
  let low = 0;
  let high = model.count; // offsets has count+1 entries
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if ((model.offsets[mid] ?? 0) <= position) low = mid;
    else high = mid - 1;
  }
  return low - 1;
}

/** `offsets` from the full heights array (length count + 1). */
function prefixOffsets(heights: number[]): number[] {
  const offsets = new Array<number>(heights.length + 1);
  offsets[0] = 0;
  for (let index = 0; index < heights.length; index += 1) {
    offsets[index + 1] = offsets[index]! + heights[index]!;
  }
  return offsets;
}

/** Recomputes `offsets` from `from` to the end (a suffix update). */
function recomputeOffsetsFrom(model: HeightModel, from: number): void {
  for (let index = Math.max(0, from); index < model.count; index += 1) {
    model.offsets[index + 1] = model.offsets[index]! + model.heights[index]!;
  }
}
