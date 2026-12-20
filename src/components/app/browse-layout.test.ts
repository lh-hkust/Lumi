import { describe, expect, it } from "vitest";

import {
  GRID_MAX_COLUMNS,
  cardActionsVisible,
  effectiveCardMinPx,
  gridColumnsOf,
  layoutLengthPx,
} from "@/components/app/browse-layout";

// The token-driven grid metrics + the PB-4 action-layer mount decision
// (M6 T6.5 A2/A3). Pure math, table-driven.

describe("layoutLengthPx: rem / px / % against the live root", () => {
  const cases = [
    { value: "11rem", root: 16, container: 800, px: 176 },
    { value: "13rem", root: 16, container: 800, px: 208 },
    { value: "0.75rem", root: 16, container: 800, px: 12 },
    { value: "1.25rem", root: 20, container: 800, px: 25 },
    { value: "100%", root: 16, container: 600, px: 600 },
    { value: "50%", root: 16, container: 600, px: 300 },
    { value: "12px", root: 16, container: 600, px: 12 },
    { value: " 11rem ", root: 16, container: 600, px: 176 },
  ] as const;
  for (const c of cases) {
    it(`"${c.value}" @root ${c.root} → ${c.px}px`, () => {
      expect(layoutLengthPx(c.value, c.root, c.container)).toBe(c.px);
    });
  }

  const invalid = ["none", "auto", "", "banana", "11em"];
  for (const value of invalid) {
    it(`"${value}" is not a layout length → null (the caller keeps its fallback)`, () => {
      expect(layoutLengthPx(value, 16, 600)).toBeNull();
    });
  }
});

describe("gridColumnsOf: the auto-fill column count", () => {
  const cases = [
    { width: 1000, min: 176, gap: 12, columns: 5 },
    { width: 1280, min: 208, gap: 16, columns: 5 },
    { width: 300, min: 176, gap: 12, columns: 1 },
    { width: 100, min: 176, gap: 12, columns: 1 },
    { width: 4000, min: 176, gap: 12, columns: GRID_MAX_COLUMNS },
    { width: 800, min: 0, gap: 12, columns: 1 },
    { width: 800, min: -5, gap: 12, columns: 1 },
  ] as const;
  for (const c of cases) {
    it(`width ${c.width}, min ${c.min}, gap ${c.gap} → ${c.columns} columns`, () => {
      expect(gridColumnsOf(c.width, c.min, c.gap)).toBe(c.columns);
    });
  }

  it("never exceeds the ceiling nor drops below one column", () => {
    for (let width = 0; width < 6000; width += 137) {
      const columns = gridColumnsOf(width, 176, 12);
      expect(columns).toBeGreaterThanOrEqual(1);
      expect(columns).toBeLessThanOrEqual(GRID_MAX_COLUMNS);
    }
  });
});

describe("cardActionsVisible: the PB-4 mount decision", () => {
  const cases = [
    { hovered: false, focus: false, selecting: false, visible: false },
    { hovered: true, focus: false, selecting: false, visible: true },
    { hovered: false, focus: true, selecting: false, visible: true },
    { hovered: true, focus: true, selecting: false, visible: true },
    { hovered: true, focus: true, selecting: true, visible: false },
    { hovered: false, focus: false, selecting: true, visible: false },
  ] as const;
  for (const c of cases) {
    it(`hover=${c.hovered} focus=${c.focus} selecting=${c.selecting} → ${c.visible}`, () => {
      expect(cardActionsVisible(c.hovered, c.focus, c.selecting)).toBe(c.visible);
    });
  }
});

describe("effectiveCardMinPx: the sidebar-aware floor (P2-1, L4 intent)", () => {
  const cases = [
    { normal: 176, narrow: 144, open: true, px: 144 },
    { normal: 176, narrow: 144, open: false, px: 176 },
    { normal: 208, narrow: 144, open: true, px: 144 },
    { normal: 208, narrow: 144, open: false, px: 208 },
  ] as const;
  for (const c of cases) {
    it(`normal=${c.normal} narrow=${c.narrow} paneOpen=${c.open} → ${c.px}`, () => {
      expect(effectiveCardMinPx(c.normal, c.narrow, c.open)).toBe(c.px);
    });
  }

  it("the default window keeps three columns with the pane open (960px shell math)", () => {
    // The 960x640 shell: nav 13rem + inset card + page padding + groups
    // pane leaves ~466px of result column; the narrow floor reads three.
    expect(gridColumnsOf(466, effectiveCardMinPx(176, 144, true), 12)).toBe(3);
    expect(gridColumnsOf(466, effectiveCardMinPx(176, 144, false), 12)).toBe(2);
  });
});
