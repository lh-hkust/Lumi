import { afterEach, describe, expect, it } from "vitest";

import {
  averageTone,
  cachedTone,
  firstCoverTone,
  rememberTone,
  resetCoverTones,
  subscribeCoverTones,
  toneCss,
} from "@/components/app/cover-tone";

// The cover dominant-tone lane (M6 T6.5 A3, PB-3): the pure averaging
// math, the CSS string, and the bounded cache + first-tone subscription.
// The canvas sampling itself needs a browser and is the live pass.

afterEach(() => resetCoverTones());

describe("averageTone: the alpha-weighted mean", () => {
  it("a solid opaque color averages to itself", () => {
    // Two pixels of rgb(200 100 50), fully opaque.
    const pixels = [200, 100, 50, 255, 200, 100, 50, 255];
    expect(averageTone(pixels)).toEqual({ r: 200, g: 100, b: 50 });
  });

  it("mixes two colors by their alpha", () => {
    // One opaque red, one half-alpha blue → the mean leans red.
    const pixels = [255, 0, 0, 255, 0, 0, 255, 128];
    const tone = averageTone(pixels);
    expect(tone).not.toBeNull();
    expect(tone!.r).toBeGreaterThan(tone!.b);
  });

  it("fully transparent pixels contribute nothing", () => {
    const pixels = [255, 0, 0, 0, 0, 255, 0, 255];
    expect(averageTone(pixels)).toEqual({ r: 0, g: 255, b: 0 });
  });

  it("an all-transparent image has no tone", () => {
    expect(averageTone([10, 20, 30, 0, 40, 50, 60, 0])).toBeNull();
  });

  it("an empty buffer has no tone", () => {
    expect(averageTone([])).toBeNull();
  });
});

describe("toneCss", () => {
  it("renders the modern space-separated rgb() form", () => {
    expect(toneCss({ r: 12, g: 34, b: 56 })).toBe("rgb(12 34 56)");
  });
});

describe("the bounded tone cache", () => {
  it("remembers and recalls a tone by path", () => {
    rememberTone("a/cover.jpg", "rgb(1 2 3)");
    expect(cachedTone("a/cover.jpg")).toBe("rgb(1 2 3)");
    expect(cachedTone("missing.jpg")).toBeNull();
  });

  it("evicts the oldest past the 200 cap", () => {
    for (let i = 0; i < 205; i += 1) rememberTone(`p${i}.jpg`, `rgb(${i} 0 0)`);
    expect(cachedTone("p0.jpg")).toBeNull();
    expect(cachedTone("p204.jpg")).toBe("rgb(204 0 0)");
  });
});

describe("the first-tone subscription (night's ambient seed)", () => {
  it("the first tone lands once and notifies subscribers", () => {
    let calls = 0;
    const unsubscribe = subscribeCoverTones(() => {
      calls += 1;
    });
    expect(firstCoverTone()).toBeNull();
    rememberTone("a.jpg", "rgb(9 9 9)");
    rememberTone("b.jpg", "rgb(8 8 8)");
    expect(firstCoverTone()).toBe("rgb(9 9 9)");
    expect(calls).toBe(1);
    unsubscribe();
    resetCoverTones();
    rememberTone("c.jpg", "rgb(7 7 7)");
    expect(calls).toBe(1);
  });
});