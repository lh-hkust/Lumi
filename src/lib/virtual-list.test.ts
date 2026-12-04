import { describe, expect, it } from "vitest";

import {
  createHeightModel,
  offsetY,
  resizeHeightModel,
  setMeasuredHeight,
  totalHeight,
  visibleWindow,
  type HeightModel,
} from "@/lib/virtual-list";

// The FR-LB-04-N1 render-count budget, pinned without a DOM: the
// visible window IS the mount set (only [start, end) rows render), so a
// scroll simulation over the windowing function is the render count.
// The budget assertions mirror what a 60fps frame can afford: a window
// of ≤ ~2 viewport-depths plus overscan, never the 1000-item list.

/** A full scroll-through simulation report. */
interface ScrollReport {
  /** The largest window any single frame mounted. */
  maxWindow: number;
  /** Every index any frame ever mounted (distinct mounts). */
  distinctMounted: number;
  /** The largest count of NEW row contents any single frame mounted. */
  maxMountsPerFrame: number;
}

/**
 * Simulates the renderer: each frame computes the window at the current
 * scroll offset, mounts the entering rows, and keeps the staying rows
 * (positions update; contents do not re-render — the memoized row
 * contract). Scrolls `step` pixels per 60fps frame until the end.
 */
function scrollThrough(
  model: HeightModel,
  viewport: number,
  overscan: number,
  step: number,
): ScrollReport {
  const mountedEver = new Set<number>();
  let previous = new Set<number>();
  let maxWindow = 0;
  let maxMountsPerFrame = 0;
  const total = totalHeight(model);
  for (let scrollTop = 0; ; scrollTop += step) {
    const window = visibleWindow(model, scrollTop, viewport, overscan);
    const current = new Set<number>();
    for (let index = window.start; index < window.end; index += 1) {
      current.add(index);
      mountedEver.add(index);
    }
    let mountsThisFrame = 0;
    for (const index of current) {
      if (!previous.has(index)) mountsThisFrame += 1;
    }
    maxWindow = Math.max(maxWindow, current.size);
    maxMountsPerFrame = Math.max(maxMountsPerFrame, mountsThisFrame);
    previous = current;
    if (scrollTop + viewport >= total) break;
  }
  return {
    maxWindow,
    distinctMounted: mountedEver.size,
    maxMountsPerFrame,
  };
}

describe("the visible window (the mount set)", () => {
  it("mounts a bounded window of a 1000-item list, never the list", () => {
    const model = createHeightModel(1000, 200);
    const window = visibleWindow(model, 0, 600, 6);
    // 600px viewport / 200px rows = 3 rows + 6 overscan behind the end
    // (the leading overscan clamps at the top).
    expect(window).toEqual({ start: 0, end: 9 });
    expect(window.end - window.start).toBeLessThan(1000 / 10);
  });

  it("answers the top window before the container is measured", () => {
    const model = createHeightModel(100, 200);
    expect(visibleWindow(model, 0, 0, 5)).toEqual({ start: 0, end: 6 });
  });

  it("answers an empty window for an empty model", () => {
    expect(visibleWindow(createHeightModel(0, 200), 0, 600, 6)).toEqual({ start: 0, end: 0 });
  });

  it("walks variable heights correctly (the binary search)", () => {
    // Heights 100/50/50/200 → offsets [0,100,150,200,400].
    const model = createHeightModel(4, 100);
    setMeasuredHeight(model, 1, 50);
    setMeasuredHeight(model, 2, 50);
    setMeasuredHeight(model, 3, 200);
    // A viewport at [100, 200): rows 1 and 2.
    expect(visibleWindow(model, 100, 100, 0)).toEqual({ start: 1, end: 3 });
    // At the very bottom (and even scrolled past it): the last row
    // still renders — the tail never blanks.
    expect(visibleWindow(model, 300, 100, 0)).toEqual({ start: 3, end: 4 });
    expect(visibleWindow(model, 400, 100, 0)).toEqual({ start: 3, end: 4 });
  });
});

describe("the render-count budget over a 1000-item scroll (N1)", () => {
  it("keeps every frame's window bounded while visiting every row once", () => {
    const model = createHeightModel(1000, 200);
    // A wheel-scroll's step: ~2 rows per frame.
    const report = scrollThrough(model, 600, 6, 400);
    // The window never exceeds the budget (3 viewport rows + 12 overscan
    // + slack) — at 60fps that is the per-frame DOM work.
    expect(report.maxWindow).toBeLessThanOrEqual(16);
    // Every row mounted exactly once across the whole scroll — the full
    // list was browsable, but no frame ever held more than the window.
    expect(report.distinctMounted).toBe(1000);
    // The mounts any single frame performs (the actual content renders).
    expect(report.maxMountsPerFrame).toBeLessThanOrEqual(16);
  });

  it("stays bounded with measured (variable) heights", () => {
    const model = createHeightModel(1000, 200);
    // A realistic mixed profile: some rows taller, some shorter.
    for (let index = 0; index < 1000; index += 7) {
      setMeasuredHeight(model, index, 90 + (index % 5) * 40);
    }
    const report = scrollThrough(model, 600, 6, 200);
    expect(report.maxWindow).toBeLessThanOrEqual(20);
    expect(report.distinctMounted).toBe(1000);
  });
});

describe("the height model", () => {
  it("shifts only the suffix offsets when a row's height changes", () => {
    const model = createHeightModel(10, 100);
    expect(offsetY(model, 5)).toBe(500);
    expect(setMeasuredHeight(model, 3, 180)).toBe(true);
    // Row 3 grows by 80: everything after shifts, nothing before moves.
    expect(offsetY(model, 3)).toBe(300);
    expect(offsetY(model, 5)).toBe(580);
    expect(offsetY(model, 1)).toBe(100);
    expect(totalHeight(model)).toBe(1080);
    // Re-measuring the same height is a no-op (no re-render).
    expect(setMeasuredHeight(model, 3, 180)).toBe(false);
  });

  it("preserves measured heights across a pagination resize", () => {
    const model = createHeightModel(100, 200);
    setMeasuredHeight(model, 3, 333);
    const grown = resizeHeightModel(model, 160, 200);
    expect(grown.count).toBe(160);
    expect(grown.heights[3]).toBe(333);
    expect(grown.measured[3]).toBe(true);
    expect(grown.heights[100]).toBe(200);
    expect(grown.measured[100]).toBe(false);
    expect(offsetY(grown, 4)).toBe(200 + 200 + 200 + 333);
  });

  it("ignores measurements outside the range", () => {
    const model = createHeightModel(5, 100);
    expect(setMeasuredHeight(model, -1, 50)).toBe(false);
    expect(setMeasuredHeight(model, 5, 50)).toBe(false);
    expect(totalHeight(model)).toBe(500);
  });
});
