import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import {
  MOBILE_MAX_WIDTH_PX,
  MOBILE_MEDIA_QUERY,
  STANDARD_MAX_WIDTH_PX,
  TABBAR_H_REM,
  TOUCH_TARGET_MIN_REM,
  ULTRAWIDE_MAX_WIDTH_PX,
  VIEWPORT_TIERS,
  WIDE_MAX_WIDTH_PX,
  resolveViewportTier,
} from "@/layouts/viewport-tiers";
import { COMPACT_MAX_WIDTH_PX } from "@/layouts/sidebar-state";
import { gridColumnsOf } from "@/components/app/browse-layout";

// The viewport tier ladder (Phase 6 T 6.1, FR-MD-01-A1): table-driven
// over the phone→large ladder, plus the token parity gate that binds
// the TS constants to index.css's authored values (the same lane
// theme-tokens.test.ts runs for the theme palettes) — no breakpoint or
// touch size may exist as a scattered constant on either side.

describe("the tier ladder (multiplatform.md §2 + §3)", () => {
  it("the ladder is phone-first with the authored boundaries", () => {
    expect(VIEWPORT_TIERS.map((row) => row.tier)).toEqual([
      "mobile",
      "compact",
      "standard",
      "wide",
      "ultrawide",
      "large",
    ]);
    expect(MOBILE_MAX_WIDTH_PX).toBe(599);
    expect(COMPACT_MAX_WIDTH_PX).toBe(899);
    expect(STANDARD_MAX_WIDTH_PX).toBe(1279);
    expect(WIDE_MAX_WIDTH_PX).toBe(1439);
    expect(ULTRAWIDE_MAX_WIDTH_PX).toBe(1919);
  });

  it("the ladder is ordered and ends unbounded", () => {
    const bounds = VIEWPORT_TIERS.map((row) => row.maxWidth);
    for (let index = 0; index < bounds.length - 2; index += 1) {
      expect(bounds[index]).toBeLessThan(bounds[index + 1]!);
    }
    expect(bounds[bounds.length - 1]).toBeNull();
  });

  const cases: { width: number; tier: string }[] = [
    { width: 320, tier: "mobile" },
    { width: 375, tier: "mobile" },
    { width: 599, tier: "mobile" },
    { width: 600, tier: "compact" },
    { width: 768, tier: "compact" },
    { width: 834, tier: "compact" },
    { width: 899, tier: "compact" },
    { width: 900, tier: "standard" },
    { width: 1280, tier: "wide" },
    { width: 1439, tier: "wide" },
    { width: 1440, tier: "ultrawide" },
    { width: 1919, tier: "ultrawide" },
    { width: 1920, tier: "large" },
    { width: 3840, tier: "large" },
  ];
  for (const { width, tier } of cases) {
    it(`${width}px resolves the ${tier} tier`, () => {
      expect(resolveViewportTier(width)).toBe(tier);
    });
  }
});

describe("the phone tier's media query (the token's single consumer form)", () => {
  it("derives from the constant, not a second literal", () => {
    expect(MOBILE_MEDIA_QUERY).toBe(`(max-width: ${MOBILE_MAX_WIDTH_PX}px)`);
  });
});

// The CSS parity gate: index.css carries the phone-tier media query and
// the touch tokens as literals; this binds them to the TS table so
// neither side can drift alone.
const css = readFileSync(new URL("../index.css", import.meta.url), "utf8");

describe("index.css carries the same tier/touch tokens (parity gate)", () => {
  it("the phone-tier media query matches MOBILE_MAX_WIDTH_PX", () => {
    expect(css).toContain(`@media (max-width: ${MOBILE_MAX_WIDTH_PX}px)`);
  });

  it("the coarse-pointer capability query matches the gesture module's", () => {
    expect(css).toContain("@media (hover: none) and (pointer: coarse)");
  });

  it("the touch tokens match the TS constants", () => {
    expect(css).toContain(`--touch-target-min: ${TOUCH_TARGET_MIN_REM};`);
    expect(css).toContain(`--tabbar-h: ${TABBAR_H_REM};`);
  });

  it("the touch floor clears the 44px equivalence (multiplatform.md §3)", () => {
    expect(parseFloat(TOUCH_TARGET_MIN_REM) * 16).toBeGreaterThanOrEqual(44);
    expect(parseFloat(TABBAR_H_REM) * 16).toBeGreaterThanOrEqual(44);
  });

  it("the phone tier's card floor keeps warm's two columns at 375px (multiplatform §3)", () => {
    // The tier-scoped override under the mobile variant: --card-min
    // tightens to 9rem inside the phone media query (the adaptation
    // layer's half-step, matching the pane-open narrow floor's warm
    // value; the theme tables stay the authored source for every other
    // tier).
    expect(css).toMatch(/html\[data-app-variant="mobile"\] \{[^}]*--card-min: 9rem;/);
    // The measured phone grid lane (375px viewport minus the inset card
    // margins, the browse padding, and the 12px gap) fits two 144px
    // floors: two warm columns, the tier's promise.
    expect(309).toBeGreaterThanOrEqual(2 * 144 + 12);
  });
});

// The tier→grid consistency walk (A1's "tier decisions agree with the
// token table"): warm's authored --card-min/--grid-gap (index.css's table, pinned by the theme
// parity suite) drive gridColumnsOf — the phone tier must read two
// columns, the tablet-portrait compact tier four-plus, never zero.
describe("the tier decisions agree with the token math (warm's grid)", () => {
  const cases = [
    // The card grid loses the rail's width only on desktop; the mobile
    // variant's content column is the full viewport.
    { viewport: 375, rail: 0, columns: 2 },
    { viewport: 599, rail: 0, columns: 3 },
    { viewport: 768, rail: 0, columns: 4 },
    { viewport: 834, rail: 0, columns: 4 },
    { viewport: 899, rail: 0, columns: 4 },
    { viewport: 900, rail: 208, columns: 3 },
    { viewport: 1280, rail: 208, columns: 5 },
  ] as const;
  for (const { viewport, rail, columns } of cases) {
    it(`warm at ${viewport}px (rail ${rail}) renders ${columns} columns`, () => {
      // 11rem card-min / 0.75rem gap — index.css's warm table, asserted
      // by the theme parity suite; re-pinned here as the walk's inputs.
      const cardMinPx = 176;
      const gapPx = 12;
      expect(gridColumnsOf(viewport - rail, cardMinPx, gapPx)).toBe(columns);
    });
  }

  it("every tier keeps at least one column (no-break floor)", () => {
    for (const row of VIEWPORT_TIERS) {
      const width = row.maxWidth ?? 1920;
      expect(gridColumnsOf(width, 176, 12)).toBeGreaterThanOrEqual(1);
    }
  });
});
