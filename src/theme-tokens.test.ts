import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { COLOR_TOKENS, LAYOUT_TOKENS, PRESETS, oklchToString, type PresetId } from "@/theme";

// The token layer's parity gate (M6 T6.3): src/index.css carries the three
// preset tables for the CSS cascade; src/theme.ts carries the same tables
// structured for the derivation engine. Two copies exist on purpose (the
// CSS layer must paint presets without JS); THIS suite binds them so they
// cannot drift. It also pins the Tailwind wiring contract (design-language
// §1.5), the sidebar alias (themes.md §2.4 P1-1), the reduced-motion kill
// (§4.2), and the px-font-size red line.

const css = readFileSync(new URL("./index.css", import.meta.url), "utf8");

/** The declaration block of one top-level selector (no nested braces). */
function blockOf(selector: string): string {
  const start = css.indexOf(`${selector} {`);
  expect(start, `the ${selector} block exists`).toBeGreaterThan(-1);
  const end = css.indexOf("\n}", start);
  expect(end, `the ${selector} block closes`).toBeGreaterThan(start);
  return css.slice(start, end);
}

/** The custom-property declarations of a block, name -> trimmed value. */
function declarations(block: string): Map<string, string> {
  const map = new Map<string, string>();
  const pattern = /^\s*(--[\w-]+):\s*([^;]+);/gm;
  for (const match of block.matchAll(pattern)) {
    map.set(match[1], match[2].trim());
  }
  return map;
}

const PRESET_SELECTORS: Record<PresetId, string> = {
  warm: ":root",
  night: '[data-theme="night"]',
  stream: '[data-theme="stream"]',
};

describe.each([["warm"], ["night"], ["stream"]] as const)(
  "the %s CSS table matches the engine registry token-for-token",
  (preset) => {
    const declarations_ = declarations(blockOf(PRESET_SELECTORS[preset]));

    it.each([...COLOR_TOKENS])("%s carries the authored oklch value", (token) => {
      expect(declarations_.get(token)).toBe(oklchToString(PRESETS[preset].colors[token]));
    });

    it.each([...LAYOUT_TOKENS])("layout %s carries the authored value", (token) => {
      expect(declarations_.get(token)).toBe(PRESETS[preset].layout[token]);
    });

    it("carries the complete vocabulary — no token missing from the CSS side", () => {
      for (const token of [...COLOR_TOKENS, ...LAYOUT_TOKENS]) {
        expect(declarations_.has(token), `${preset} ${token}`).toBe(true);
      }
    });
  },
);

describe("the Tailwind wiring contract (design-language §1.5)", () => {
  it.each([
    ["--color-favorite", "var(--favorite)"],
    ["--color-favorite-foreground", "var(--favorite-foreground)"],
    ["--color-love", "var(--love)"],
    ["--color-love-foreground", "var(--love-foreground)"],
    ["--color-add", "var(--add)"],
    ["--color-add-foreground", "var(--add-foreground)"],
    ["--color-restore", "var(--restore)"],
    ["--color-restore-foreground", "var(--restore-foreground)"],
  ])("registers %s as %s in @theme inline", (name, value) => {
    const inline = css.slice(css.indexOf("@theme inline"));
    expect(inline).toContain(`${name}: ${value};`);
  });

  it("aliases --spacing-sidebar onto --sidebar-w (the single width source)", () => {
    expect(css).toContain("--spacing-sidebar: var(--sidebar-w);");
    // The old static spelling must be gone — one source, no drift.
    expect(css).not.toContain("--spacing-sidebar: 13rem;");
  });

  it("exposes the density tokens as spacing utilities", () => {
    expect(css).toContain("--spacing-card-pad: var(--card-pad);");
    expect(css).toContain("--spacing-grid-gap: var(--grid-gap);");
  });

  it("keeps the elevation mapping and the brand tokens", () => {
    expect(css).toContain("--shadow-elevation-1: var(--elevation-1);");
    expect(css).toContain("--shadow-elevation-2: var(--elevation-2);");
    expect(css).toContain("--brand-from: oklch(0.709 0.183 49.4);");
    expect(css).toContain("--brand-to: oklch(0.827 0.164 81.9);");
  });

  it("keeps .dark as the variant scope only — no color tokens of its own", () => {
    expect(css).toContain("@custom-variant dark (&:is(.dark *));");
    expect(css).not.toMatch(/^\.dark \{/m);
  });
});

describe("the reduced-motion dual-channel kill (design-language §4.2)", () => {
  it("channel B: the html attribute kills durations, not states", () => {
    expect(css).toContain('html[data-reduced-motion="true"]');
    expect(css).toContain("animation-duration: 0.01ms !important;");
    expect(css).toContain("transition-duration: 0s !important;");
    expect(css).toContain("scroll-behavior: auto !important;");
  });

  it("channel A: the OS media query kills too, unless the user opted out", () => {
    expect(css).toContain("@media (prefers-reduced-motion: reduce)");
    expect(css).toContain('html:not([data-reduced-motion="false"])');
  });
});

describe("the sizing red lines", () => {
  it("no px font size anywhere in the token layer", () => {
    expect(css).not.toMatch(/font-size:[^;]*\dpx/);
  });

  it("the radius derivatives use rem increments", () => {
    expect(css).toContain("--radius-sm: calc(var(--radius) - 0.25rem);");
    expect(css).toContain("--radius-xl: calc(var(--radius) + 0.25rem);");
  });
});
