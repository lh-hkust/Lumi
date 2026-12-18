import { describe, expect, it } from "vitest";

import {
  COLOR_TOKENS,
  CONTRAST_TARGET,
  DENSITY_LAYOUT,
  FOREGROUND_TOKENS,
  GUARD_L_CAP,
  LAYOUT_TOKENS,
  PRESETS,
  PRESET_IDS,
  SURFACE_TOKENS,
  clampRadius,
  contrastRatio,
  deriveCustomTheme,
  guardAccentPair,
  isLegalColorValue,
  modeInk,
  normalizeHue,
  oklchToString,
  parseOklch,
  sanitizeCustomTheme,
  sanitizeOverrides,
  type ColorToken,
  type Oklch,
} from "@/theme";

// The derivation engine's table half (M6 T6.3 A2/A5): themes.md §3.1.1's
// four mechanical rules, the pinned deterministic contrast guard (the
// T6.2 color-audit-v2 algorithm), the merge floor, and the §3.4 hostile
// input matrix. Pure functions only — no document, no IPC; the pipeline
// lanes live in theme.test.ts.

/** The foreground pairs the T6.2 audit swept (all must clear AA). */
const AUDIT_PAIRS: ReadonlyArray<readonly [ColorToken, ColorToken]> = [
  ["--foreground", "--background"],
  ["--card-foreground", "--card"],
  ["--popover-foreground", "--popover"],
  ["--secondary-foreground", "--secondary"],
  ["--muted-foreground", "--muted"],
  ["--accent-foreground", "--accent"],
  ["--sidebar-foreground", "--sidebar"],
  ["--sidebar-accent-foreground", "--sidebar-accent"],
  ["--primary-foreground", "--primary"],
  ["--favorite-foreground", "--favorite"],
  ["--love-foreground", "--love"],
  ["--add-foreground", "--add"],
  ["--restore-foreground", "--restore"],
  ["--sidebar-primary-foreground", "--sidebar-primary"],
];

describe("rule ①: accentHue rotates the accent family, nothing else", () => {
  it("derives primary/ring/sidebar-primary/sidebar-ring at the base primary L/C", () => {
    const derived = deriveCustomTheme("warm", { accentHue: 30 });
    const expected = "oklch(0.59 0.137 30)";
    expect(derived.tokens["--primary"]).toBe(expected);
    expect(derived.tokens["--ring"]).toBe(expected);
    expect(derived.tokens["--sidebar-primary"]).toBe(expected);
    expect(derived.tokens["--sidebar-ring"]).toBe(expected);
  });

  it("keeps the foreground ink, chart-1 and the semantic action colors anchored", () => {
    const derived = deriveCustomTheme("warm", { accentHue: 30 });
    expect(derived.tokens["--primary-foreground"]).toBe("oklch(0.15 0.03 63)");
    expect(derived.tokens["--sidebar-primary-foreground"]).toBe("oklch(0.15 0.03 63)");
    // chart-1 is authored independently — explicitly not an accent follower.
    expect(derived.tokens["--chart-1"]).toBe("oklch(0.59 0.137 63)");
    expect(derived.tokens["--favorite"]).toBe("oklch(0.8 0.16 85)");
    expect(derived.tokens["--love"]).toBe("oklch(0.65 0.19 25)");
    expect(derived.tokens["--add"]).toBe("oklch(0.6 0.11 182)");
    expect(derived.tokens["--restore"]).toBe("oklch(0.7 0.16 159)");
  });

  it("without accentHue the accent family keeps the base hue", () => {
    const derived = deriveCustomTheme("night", {});
    expect(derived.tokens["--primary"]).toBe("oklch(0.82 0.14 85)");
  });
});

describe("rule ②: surfaceHue rotates exactly the 11 surface tokens", () => {
  const derived = deriveCustomTheme("warm", { surfaceHue: 200 });

  it.each([...SURFACE_TOKENS])("%s takes the rotated hue at its authored L/C", (token) => {
    const base = PRESETS.warm.colors[token];
    expect(derived.tokens[token]).toBe(oklchToString({ ...base, h: 200 }));
  });

  it("the surface list is exactly the spec's eleven", () => {
    expect([...SURFACE_TOKENS]).toEqual([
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
    ]);
  });

  it("foregrounds keep their base hue — the readability anchor", () => {
    for (const token of FOREGROUND_TOKENS) {
      expect(derived.tokens[token]).toBe(oklchToString(PRESETS.warm.colors[token]));
    }
  });

  it("semantic action colors follow neither hue rotation", () => {
    expect(derived.tokens["--favorite"]).toBe(oklchToString(PRESETS.warm.colors["--favorite"]));
    expect(derived.tokens["--love"]).toBe(oklchToString(PRESETS.warm.colors["--love"]));
    expect(derived.tokens["--add"]).toBe(oklchToString(PRESETS.warm.colors["--add"]));
    expect(derived.tokens["--restore"]).toBe(oklchToString(PRESETS.warm.colors["--restore"]));
    expect(derived.tokens["--destructive"]).toBe(
      oklchToString(PRESETS.warm.colors["--destructive"]),
    );
  });
});

describe("rule ③: cross-mode derivation from the constant table + the guard", () => {
  it("warm+dark takes the dark L/C at warm's hues (surfaces and foregrounds)", () => {
    const derived = deriveCustomTheme("warm", { mode: "dark" });
    expect(derived.mode).toBe("dark");
    expect(derived.tokens["--background"]).toBe("oklch(0.17 0.02 85)");
    expect(derived.tokens["--card"]).toBe("oklch(0.22 0.02 0)");
    expect(derived.tokens["--sidebar"]).toBe("oklch(0.2 0.02 78)");
    expect(derived.tokens["--border"]).toBe("oklch(1 0 80 / 10%)");
    expect(derived.tokens["--input"]).toBe("oklch(1 0 80 / 15%)");
    expect(derived.tokens["--foreground"]).toBe("oklch(0.95 0.01 60)");
    expect(derived.tokens["--muted-foreground"]).toBe("oklch(0.7 0.02 65)");
    expect(derived.tokens["--sidebar-foreground"]).toBe("oklch(0.92 0.01 60)");
  });

  it("the pinned worked example: warm+dark lifts primary L 0.59 → 0.61 (4.26 → 4.62)", () => {
    const derived = deriveCustomTheme("warm", { mode: "dark" });
    expect(derived.tokens["--primary"]).toBe("oklch(0.61 0.137 63.2)");
    expect(derived.tokens["--ring"]).toBe("oklch(0.61 0.137 63.2)");
    expect(derived.tokens["--sidebar-primary"]).toBe("oklch(0.61 0.137 63.2)");
    expect(derived.tokens["--sidebar-ring"]).toBe("oklch(0.61 0.137 63.2)");
    // The cross-mode ink comes from the mode table at the base ink hue.
    expect(derived.tokens["--primary-foreground"]).toBe("oklch(0.2 0.03 63)");
    const primary = parseOklch(derived.tokens["--primary"])!;
    expect(contrastRatio(modeInk("dark", 63), primary)).toBeGreaterThanOrEqual(CONTRAST_TARGET);
  });

  it("a rotated hue can need a different lift: warm+dark+hue265 stops at L 0.60", () => {
    const derived = deriveCustomTheme("warm", { mode: "dark", accentHue: 265 });
    expect(derived.tokens["--primary"]).toBe("oklch(0.6 0.137 265)");
  });

  it("the accent family L/C always come from the base primary, not the mode", () => {
    // night primary is L 0.82; crossing to light keeps 0.82 (guard passes).
    const derived = deriveCustomTheme("night", { mode: "light" });
    expect(derived.tokens["--primary"]).toBe("oklch(0.82 0.14 85)");
    expect(derived.tokens["--primary-foreground"]).toBe("oklch(0.15 0.03 70)");
    // stream+dark passes without a lift (4.57 at L 0.59).
    const streamDark = deriveCustomTheme("stream", { mode: "dark" });
    expect(streamDark.tokens["--primary"]).toBe("oklch(0.59 0.09 190)");
  });

  it("same-mode derivation keeps the base authored foregrounds", () => {
    const derived = deriveCustomTheme("stream", { accentHue: 100 });
    expect(derived.tokens["--primary-foreground"]).toBe("oklch(0.15 0.02 190)");
  });
});

describe("the contrast guard (deterministic, monotone, bounded)", () => {
  const ink = modeInk("dark", 63);
  const fallback = {
    primary: PRESETS.warm.colors["--primary"],
    foreground: PRESETS.warm.colors["--primary-foreground"],
  };

  it("passes a compliant pair through untouched", () => {
    const result = guardAccentPair({
      primary: { l: 0.82, c: 0.14, h: 85 },
      foreground: { l: 0.2, c: 0.03, h: 70 },
      ink: modeInk("dark", 70),
      fallback,
    });
    expect(result.lifted).toBe(false);
    expect(result.fellBack).toBe(false);
    expect(result.primary.l).toBe(0.82);
  });

  it("lifts in +0.01 steps until AA is met (the worked example's two steps)", () => {
    const result = guardAccentPair({
      primary: { l: 0.59, c: 0.137, h: 63.2 },
      foreground: ink,
      ink,
      fallback,
    });
    expect(result.lifted).toBe(true);
    expect(result.fellBack).toBe(false);
    expect(result.primary.l).toBe(0.61);
    expect(contrastRatio(ink, result.primary)).toBeGreaterThanOrEqual(CONTRAST_TARGET);
  });

  it("falls back to the base pair when even the cap cannot reach AA", () => {
    // A white ink against a LIGHT primary: contrast is already below AA
    // and raising L only lowers it — the bounded fallback fires
    // (synthetic ink drives the branch; the pipeline pins the mode's
    // dark ink per spec).
    const white: Oklch = { l: 1, c: 0, h: 0 };
    const result = guardAccentPair({
      primary: { l: 0.8, c: 0.05, h: 85 },
      foreground: white,
      ink: white,
      fallback,
    });
    expect(result.fellBack).toBe(true);
    expect(result.primary).toEqual(fallback.primary);
    expect(result.foreground).toEqual(fallback.foreground);
  });

  it("never exceeds the L cap", () => {
    const white: Oklch = { l: 1, c: 0, h: 0 };
    const result = guardAccentPair({
      primary: { l: 0.84, c: 0.02, h: 265 },
      foreground: white,
      ink: white,
      fallback,
    });
    expect(result.primary.l).toBeLessThanOrEqual(GUARD_L_CAP);
  });

  it("reproduces the T6.2 audit grid (warm C 0.137 h 63.2 vs the dark inks)", () => {
    const dark20: Oklch = { l: 0.2, c: 0.03, h: 63 };
    const dark15: Oklch = { l: 0.15, c: 0.03, h: 63 };
    const at = (l: number) => ({ l, c: 0.137, h: 63.2 });
    expect(contrastRatio(dark20, at(0.59))).toBeCloseTo(4.26, 2);
    expect(contrastRatio(dark20, at(0.6))).toBeCloseTo(4.44, 2);
    expect(contrastRatio(dark20, at(0.61))).toBeCloseTo(4.62, 2);
    expect(contrastRatio(dark15, at(0.59))).toBeCloseTo(4.63, 2);
  });

  it.each([...PRESET_IDS])("every %s foreground pair clears AA (the authored sweep)", (preset) => {
    for (const [fg, bg] of AUDIT_PAIRS) {
      const ratio = contrastRatio(PRESETS[preset].colors[fg], PRESETS[preset].colors[bg]);
      expect(ratio, `${preset} ${fg}/${bg}`).toBeGreaterThanOrEqual(CONTRAST_TARGET);
    }
  });
});

describe("rule ④: density governs custom overrides only (R2)", () => {
  it.each([
    ["compact", "0.5rem", "0.5rem", "10rem"],
    ["comfortable", "0.5rem", "0.75rem", "11rem"],
    ["spacious", "0.75rem", "1rem", "13rem"],
  ] as const)("density %s maps to pad %s / gap %s / min %s", (density, pad, gap, min) => {
    const derived = deriveCustomTheme("warm", { density });
    expect(derived.layout["--card-pad"]).toBe(pad);
    expect(derived.layout["--grid-gap"]).toBe(gap);
    expect(derived.layout["--card-min"]).toBe(min);
    expect(DENSITY_LAYOUT[density]).toEqual({ cardPad: pad, gridGap: gap, cardMin: min });
  });

  it("presets keep their authored §2.4 values — night pad 0.5rem, stream pad 0.75rem", () => {
    expect(PRESETS.night.layout["--card-pad"]).toBe("0.5rem");
    expect(PRESETS.stream.layout["--card-pad"]).toBe("0.75rem");
    expect(deriveCustomTheme("night", {}).layout["--card-pad"]).toBe("0.5rem");
    expect(deriveCustomTheme("stream", {}).layout["--card-pad"]).toBe("0.75rem");
    // stream's timeline row special case survives when density is untouched.
    expect(deriveCustomTheme("stream", {}).layout["--card-min"]).toBe("100%");
  });

  it("density is orthogonal to mode (light/dark share the table)", () => {
    const light = deriveCustomTheme("warm", { density: "spacious", mode: "light" });
    const dark = deriveCustomTheme("warm", { density: "spacious", mode: "dark" });
    expect(light.layout).toEqual(dark.layout);
  });

  it("radius override clamps into [0.25, 1.5]rem and falls back when absent", () => {
    expect(deriveCustomTheme("warm", { radius: "1rem" }).layout["--radius"]).toBe("1rem");
    expect(deriveCustomTheme("warm", {}).layout["--radius"]).toBe("0.625rem");
    expect(clampRadius("2rem")).toBe("1.5rem");
    expect(clampRadius("0.1rem")).toBe("0.25rem");
    expect(clampRadius("0.75rem")).toBe("0.75rem");
    expect(clampRadius("abc")).toBeNull();
    expect(clampRadius(0.75)).toBeNull();
  });
});

describe("the merge floor: preset table → derivation → tokens (themes.md §3.3)", () => {
  it("an empty override reproduces the complete preset — no undefined token", () => {
    for (const preset of PRESET_IDS) {
      const derived = deriveCustomTheme(preset, {});
      for (const token of COLOR_TOKENS) {
        expect(derived.tokens[token], `${preset} ${token}`).toBe(
          oklchToString(PRESETS[preset].colors[token]),
        );
      }
      for (const token of LAYOUT_TOKENS) {
        expect(derived.layout[token]).toBe(PRESETS[preset].layout[token]);
      }
    }
  });

  it("a partial override leaves every other token at the preset value", () => {
    const derived = deriveCustomTheme("night", { accentHue: 300 });
    expect(derived.tokens["--favorite"]).toBe(oklchToString(PRESETS.night.colors["--favorite"]));
    expect(derived.tokens["--chart-3"]).toBe(oklchToString(PRESETS.night.colors["--chart-3"]));
    expect(derived.layout["--content-max"]).toBe("90rem");
    expect(derived.layout["--sidebar-w"]).toBe("13rem");
  });

  it("tokens overrides win last, per token, without touching neighbors", () => {
    const derived = deriveCustomTheme("warm", {
      accentHue: 30,
      tokens: { "--favorite": "oklch(0.82 0.17 90)", "--primary": "#cc7d24" },
    });
    expect(derived.tokens["--favorite"]).toBe("oklch(0.82 0.17 90)");
    expect(derived.tokens["--favorite-foreground"]).toBe(
      oklchToString(PRESETS.warm.colors["--favorite-foreground"]),
    );
    expect(derived.tokens["--primary"]).toBe("#cc7d24");
    // ring stays the derived accent — only the named token was overridden.
    expect(derived.tokens["--ring"]).toBe("oklch(0.59 0.137 30)");
  });
});

describe("the hostile input matrix (themes.md §3.4 — every row)", () => {
  it.each([[null], [undefined], [42], ["a string"], [[]], [true]])(
    "a non-object %s answers null (the caller falls back to the default preset)",
    (input) => {
      expect(sanitizeCustomTheme(input)).toBeNull();
    },
  );

  it("a missing/illegal base falls back to warm; missing overrides mean the pure preset", () => {
    expect(sanitizeCustomTheme({})!.base).toBe("warm");
    expect(sanitizeCustomTheme({ base: "purple" })!.base).toBe("warm");
    expect(sanitizeCustomTheme({ base: "night" })!.base).toBe("night");
    expect(sanitizeCustomTheme({ base: "warm" })!.overrides).toEqual({});
  });

  it("an unsupported schemaVersion is read as v1 when the fields are usable", () => {
    const clean = sanitizeCustomTheme({
      schemaVersion: 99,
      id: "x",
      base: "stream",
      overrides: {},
    });
    expect(clean).not.toBeNull();
    expect(clean!.schemaVersion).toBe(1);
    expect(clean!.base).toBe("stream");
  });

  it.each([
    [400, 40],
    [-30, 330],
    [360, 0],
    [370.5, 10.5],
    [63.2, 63.2],
  ])("hue %s wraps modulo 360 to %s", (input, expected) => {
    expect(normalizeHue(input)).toBe(expected);
    expect(sanitizeOverrides({ accentHue: input }).accentHue).toBe(expected);
    expect(sanitizeOverrides({ surfaceHue: input }).surfaceHue).toBe(expected);
  });

  it.each([["63"], [Number.NaN], [Number.POSITIVE_INFINITY], [null], [{}]])(
    "a non-numeric hue %s drops the override (the preset hue stands)",
    (input) => {
      expect(sanitizeOverrides({ accentHue: input }).accentHue).toBeUndefined();
      expect(sanitizeOverrides({ surfaceHue: input }).surfaceHue).toBeUndefined();
    },
  );

  it("radius clamps out-of-range and drops the illegal", () => {
    expect(sanitizeOverrides({ radius: "2rem" }).radius).toBe("1.5rem");
    expect(sanitizeOverrides({ radius: "0.1rem" }).radius).toBe("0.25rem");
    expect(sanitizeOverrides({ radius: "abc" }).radius).toBeUndefined();
    expect(sanitizeOverrides({ radius: 12 }).radius).toBeUndefined();
  });

  it("an illegal density falls back to comfortable; an illegal mode to the base's", () => {
    expect(sanitizeOverrides({ density: "cozy" }).density).toBe("comfortable");
    expect(sanitizeOverrides({}).density).toBeUndefined();
    expect(sanitizeOverrides({ mode: "auto" }).mode).toBeUndefined();
    expect(sanitizeOverrides({ mode: "dark" }).mode).toBe("dark");
    // The derivation then reads the base mode when the override dropped.
    expect(deriveCustomTheme("warm", sanitizeOverrides({ mode: "auto" })).mode).toBe("light");
  });

  it("a dirty token value drops that one token — neighbors survive", () => {
    const clean = sanitizeOverrides({
      tokens: {
        "--favorite": "oklch(0.82 0.17 90)",
        "--love": "url(https://evil.example/x)",
        "--primary": "expression(alert(1))",
        "--card": "red",
        "--not-a-token": "oklch(1 0 0)",
        "--border": "var(--something)",
      },
    });
    expect(clean.tokens).toEqual({ "--favorite": "oklch(0.82 0.17 90)" });
  });

  it("a hostile definition still derives a complete usable theme", () => {
    const clean = sanitizeCustomTheme({
      id: "hostile",
      base: "warm",
      overrides: {
        accentHue: 9999,
        surfaceHue: -9999,
        radius: "99rem",
        density: "ultra",
        mode: "sepia",
        tokens: { "--background": "javascript:alert(1)", "--love": "#f00" },
      },
    })!;
    const derived = deriveCustomTheme(clean.base, clean.overrides);
    for (const token of COLOR_TOKENS) expect(derived.tokens[token]).toBeTruthy();
    expect(derived.tokens["--love"]).toBe("#f00");
    expect(derived.layout["--radius"]).toBe("1.5rem");
    expect(derived.layout["--card-pad"]).toBe("0.5rem"); // comfortable fallback
  });
});

describe("the color whitelist (themes.md §3.1 — injection shapes refused)", () => {
  it.each([
    ["oklch(0.59 0.137 63.2)"],
    ["oklch(1 0 0 / 10%)"],
    ["oklch(50% 0.1 30deg)"],
    ["oklch(0.5 0.1 -30 / 0.5)"],
    ["#fff"],
    ["#ffff"],
    ["#cc7d24"],
    ["#cc7d24ff"],
    ["color-mix(in oklab, oklch(0.6 0.1 30), #fff)"],
    ["color-mix(in oklab, oklch(0.6 0.1 30) 30%, #fff)"],
    ["color-mix(in srgb, #abc, #def 50%)"],
  ])("accepts the legal color %s", (value) => {
    expect(isLegalColorValue(value)).toBe(true);
  });

  it.each([
    ["url(https://evil.example/x)"],
    ["expression(alert(1))"],
    ["javascript:alert(1)"],
    ["var(--primary)"],
    ["red"],
    ["oklch(0.5 0.1)"],
    ["oklch(0.5 0.1 30); background: url(x)"],
    ["oklch(2 0.1 30)"],
    ["oklch(0.5 -0.1 30)"],
    ["color-mix(in oklab, url(x), #fff)"],
    ["color-mix(in oklab, #fff)"],
    ["<script>alert(1)</script>"],
    [""],
    [42],
    [null],
    [undefined],
  ])("refuses %s", (value) => {
    expect(isLegalColorValue(value)).toBe(false);
  });

  it("color-mix nesting is depth-bounded", () => {
    let value = "#fff";
    for (let i = 0; i < 6; i += 1) value = `color-mix(in oklab, ${value}, #000)`;
    expect(isLegalColorValue(value)).toBe(false);
  });
});

describe("oklch parse/format (the token layer's color language)", () => {
  it("round-trips the authored spellings", () => {
    for (const preset of PRESET_IDS) {
      for (const token of COLOR_TOKENS) {
        const value = oklchToString(PRESETS[preset].colors[token]);
        const parsed = parseOklch(value);
        expect(parsed, value).not.toBeNull();
        expect(oklchToString(parsed!)).toBe(value);
      }
    }
  });

  it("accepts percentages and deg, refuses the malformed", () => {
    expect(parseOklch("oklch(50% 50% 30deg)")).toEqual({ l: 0.5, c: 0.2, h: 30 });
    expect(parseOklch("oklch(1 0 0 / 15%)")!.alpha).toBe(15);
    expect(parseOklch("oklch(0.5 0.1 30 / 0.5)")!.alpha).toBe(50);
    expect(parseOklch("oklch(0.5 0.1)")).toBeNull();
    expect(parseOklch("rgb(1 2 3)")).toBeNull();
    expect(parseOklch("oklch(0.5 0.1 30) url(x)")).toBeNull();
  });
});
