import { afterEach, describe, expect, it } from "vitest";

import {
  DEFAULT_VIBRANCY,
  VIBRANCY_SETTING_KEY,
  applyVibrancyState,
  getVibrancyPreference,
  getVibrancyState,
  isVibrancyPreference,
  refreshVibrancy,
  resolveReducedTransparency,
  setVibrancyEnabled,
} from "@/theme";

// M7 T7.3 vibrancy frontend half — the pure lanes (SSR/node environment, the
// theme.test.ts paradigm; no Tauri bridge, no DOM). The IPC-driven material
// machine is table-tested on the Rust side (ui/vibrancy.rs); the settings
// card's mount contract lives in components/app/vibrancy-settings.test.tsx.

afterEach(async () => {
  // The module mirrors are shared state — leave the defaults for the next test.
  await setVibrancyEnabled(true);
  applyVibrancyState({ state: "css", reason: null });
});

describe("the vibrancy preference mirror (D-3 binary, default on)", () => {
  it("accepts exactly on/off and refuses everything else", () => {
    expect(isVibrancyPreference("on")).toBe(true);
    expect(isVibrancyPreference("off")).toBe(true);
    for (const hostile of ["neon", "", "system", "true", null, undefined, 1, true]) {
      expect(isVibrancyPreference(hostile)).toBe(false);
    }
  });

  it("defaults to on before any persisted row is read", () => {
    expect(DEFAULT_VIBRANCY).toBe("on");
    expect(getVibrancyPreference()).toBe("on");
    expect(VIBRANCY_SETTING_KEY).toBe("ui.vibrancy");
  });

  it("the toggle flips the mirror without a bridge and never throws", async () => {
    await setVibrancyEnabled(false);
    expect(getVibrancyPreference()).toBe("off");
    await setVibrancyEnabled(true);
    expect(getVibrancyPreference()).toBe("on");
  });
});

describe("the material state mirror", () => {
  it("starts on css (the M6 baseline) before the first sync reports", () => {
    expect(getVibrancyState()).toBe("css");
  });

  it("applyVibrancyState records the reported state even without a document", () => {
    applyVibrancyState({ state: "native", reason: null });
    expect(getVibrancyState()).toBe("native");
    applyVibrancyState({ state: "opaque", reason: "reduced-transparency" });
    expect(getVibrancyState()).toBe("opaque");
    applyVibrancyState({ state: "css", reason: "user-disabled" });
    expect(getVibrancyState()).toBe("css");
  });
});

describe("the OS reduced-transparency channel", () => {
  it("answers false when matchMedia is unavailable (SSR safety)", () => {
    expect(resolveReducedTransparency()).toBe(false);
  });

  it("refreshVibrancy resolves without a bridge (error-silent contract)", async () => {
    await expect(refreshVibrancy()).resolves.toBeUndefined();
  });
});