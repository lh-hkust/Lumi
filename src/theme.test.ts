import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  CUSTOM_THEMES_SETTING_KEY,
  PRESET_IDS,
  REDUCE_MOTION_SETTING_KEY,
  THEME_PREFERENCES,
  THEME_SETTING_KEY,
  VIBRANCY_SETTING_KEY,
  applyPersistedTheme,
  deleteCustomTheme,
  exportCustomThemeJSON,
  getCurrentTheme,
  getCustomThemes,
  getReduceMotionPreference,
  getThemeState,
  importCustomThemeJSON,
  isThemePreference,
  normalizeThemePreference,
  refreshReduceMotion,
  refreshSystemTheme,
  resolveThemeState,
  saveCustomTheme,
  setReduceMotion,
  setTheme,
  setVibrancyEnabled,
  type CustomTheme,
} from "@/theme";

// The theme engine's pipeline half (M6 T6.3): the T 0.6 semantics the
// phase package pins — boot pre-application, instant switching, chrome
// sync with the resolved mode, persistence failure never rolling the UI
// back — extended with the legacy read-time mapping, the custom-theme
// store, and the reduced-motion channels.
//
// The invoke seam is mocked; the bridge and the document are stubbed
// globals (this environment carries neither by default). The derivation
// engine itself is table-tested in theme-derive.test.ts; the CSS token
// parity in theme-tokens.test.ts.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** Stubs the Tauri bridge plus the two media queries the engine reads. */
function stubBridge(opts: { dark?: boolean; reduced?: boolean } = {}): void {
  vi.stubGlobal("window", {
    __TAURI_INTERNALS__: {},
    matchMedia: vi.fn((query: string) => ({
      matches: query.includes("dark") ? Boolean(opts.dark) : Boolean(opts.reduced),
    })),
  });
}

/** A minimal document stub capturing what the engine writes onto <html>. */
function stubDocument() {
  const dataset: Record<string, string> = {};
  const toggle = vi.fn();
  const setProperty = vi.fn();
  const removeProperty = vi.fn();
  vi.stubGlobal("document", {
    documentElement: { dataset, classList: { toggle }, style: { setProperty, removeProperty } },
  });
  return { dataset, toggle, setProperty, removeProperty };
}

/** One call to the mocked invoke, shaped (command, args) for assertions. */
type InvokeCall = [string, Record<string, unknown>];

function invokeCalls(): InvokeCall[] {
  return vi
    .mocked(invoke)
    .mock.calls.map((call) => [String(call[0]), (call[1] ?? {}) as Record<string, unknown>]);
}

/** The settings key one mocked invoke call addresses (args cross IPC untyped). */
function keyOf(args: unknown): unknown {
  return (args as Record<string, unknown> | undefined)?.key;
}

/** The custom definition the CRUD lanes share. */
const SUNSET: CustomTheme = {
  schemaVersion: 1,
  id: "sunset",
  name: "Sunset",
  base: "warm",
  overrides: { accentHue: 30 },
};

beforeEach(async () => {
  // Deterministic module state: no bridge (no IPC), defaults restored,
  // custom store emptied. The document is absent unless a test stubs it.
  await setTheme("system");
  for (const theme of getCustomThemes()) deleteCustomTheme(theme.id);
  await setReduceMotion("system");
  await setVibrancyEnabled(true);
  vi.clearAllMocks();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the registry and the legacy read-time mapping (themes.md §4.2)", () => {
  it("ships three presets plus the system follower", () => {
    expect(PRESET_IDS).toEqual(["warm", "night", "stream"]);
    expect(THEME_PREFERENCES).toEqual(["system", "warm", "night", "stream"]);
  });

  it.each([
    ["light", "warm"],
    ["dark", "night"],
    ["system", "system"],
    ["warm", "warm"],
    ["night", "night"],
    ["stream", "stream"],
    ["custom:my-theme", "custom:my-theme"],
  ])("maps the persisted value %s onto %s", (stored, expected) => {
    expect(normalizeThemePreference(stored)).toBe(expected);
    expect(isThemePreference(stored)).toBe(true);
  });

  it.each([[null], [undefined], [42], [{}], ["purple"], ["custom:"], ["custom:bad id!"]])(
    "refuses the unusable value %s (the caller keeps the default)",
    (stored) => {
      expect(normalizeThemePreference(stored)).toBeNull();
      expect(isThemePreference(stored)).toBe(false);
    },
  );

  it("anchors system on warm/night by the OS mode — never stream", () => {
    stubBridge({ dark: false });
    expect(resolveThemeState("system", {}).base).toBe("warm");
    stubBridge({ dark: true });
    expect(resolveThemeState("system", {}).base).toBe("night");
  });
});

describe("theme → window-chrome sync (T U.8 semantics, resolved-mode contract)", () => {
  it("without the Tauri bridge a switch never invokes IPC (plain browser lanes)", async () => {
    await setTheme("night");
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it("a preset switch syncs the chrome + material with its resolved mode, then persists the new value", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "sync_vibrancy") return { state: "css", reason: null };
      return undefined;
    });

    await setTheme("night");

    // M7 T7.3: the material sync rides beside the chrome sync (same resolved
    // mode); the T U.8 chrome contract itself is unchanged.
    expect(invokeCalls()).toEqual([
      ["sync_window_theme", { preference: "dark" }],
      ["sync_vibrancy", { mode: "dark", enabled: true, reducedTransparency: false }],
      ["set_setting", { key: THEME_SETTING_KEY, value: "night" }],
    ]);
  });

  it("a light preset syncs light; a custom theme syncs its derived mode", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "sync_vibrancy") return { state: "css", reason: null };
      return undefined;
    });
    saveCustomTheme({ ...SUNSET, overrides: { mode: "dark" } });
    vi.clearAllMocks();

    await setTheme("warm");
    expect(invokeCalls()[0]).toEqual(["sync_window_theme", { preference: "light" }]);

    vi.clearAllMocks();
    await setTheme("custom:sunset");
    expect(invokeCalls()[0]).toEqual(["sync_window_theme", { preference: "dark" }]);
  });

  it("boot reads the four preference keys, maps the legacy value, and syncs the resolved mode + material", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "get_setting" && keyOf(args) === THEME_SETTING_KEY) return "dark";
      if (command === "sync_vibrancy") return { state: "css", reason: null };
      return null;
    });

    await applyPersistedTheme();

    expect(getCurrentTheme()).toBe("night");
    expect(invokeCalls()).toEqual([
      ["get_setting", { key: THEME_SETTING_KEY }],
      ["get_setting", { key: CUSTOM_THEMES_SETTING_KEY }],
      ["get_setting", { key: REDUCE_MOTION_SETTING_KEY }],
      ["get_setting", { key: VIBRANCY_SETTING_KEY }],
      ["sync_window_theme", { preference: "dark" }],
      ["sync_vibrancy", { mode: "dark", enabled: true, reducedTransparency: false }],
    ]);
  });

  it("a hostile vibrancy row degrades the boot mirror to off (the Rust boot stance)", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "get_setting" && keyOf(args) === VIBRANCY_SETTING_KEY) return "neon";
      if (command === "sync_vibrancy") return { state: "css", reason: "user-disabled" };
      return null;
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);

    await applyPersistedTheme();

    // The mirror degrades with the row, so the first sync carries enabled:false
    // — it cannot re-enable what the Rust boot resolver degraded. The theme
    // row is absent here, so the preference stays system (un-forced mode).
    const sync = invokeCalls().find(([command]) => command === "sync_vibrancy");
    expect(sync?.[1]).toEqual({ mode: "system", enabled: false, reducedTransparency: false });
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("a failed chrome sync is swallowed and the switch still persists", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "sync_window_theme") throw new Error("the window API hiccuped");
      if (command === "sync_vibrancy") return { state: "css", reason: null };
      return undefined;
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);

    await expect(setTheme("warm")).resolves.toBeUndefined();

    expect(invokeCalls()).toEqual([
      ["sync_window_theme", { preference: "light" }],
      ["sync_vibrancy", { mode: "light", enabled: true, reducedTransparency: false }],
      ["set_setting", { key: THEME_SETTING_KEY, value: "warm" }],
    ]);
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("an OS realignment while the preference is system re-syncs the chrome un-forced", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "sync_vibrancy") return { state: "css", reason: null };
      return undefined;
    });

    await setTheme("system");
    const resolved = refreshSystemTheme();

    expect(resolved).toBe("light");
    const calls = invokeCalls();
    // The chrome stays un-forced (system); the material sync follows it as
    // the pipeline's last call (M7 T7.3).
    expect(calls).toContainEqual(["sync_window_theme", { preference: "system" }]);
    expect(calls[calls.length - 1]).toEqual([
      "sync_vibrancy",
      { mode: "system", enabled: true, reducedTransparency: false },
    ]);
  });

  it("an OS change never overwrites a pinned preset or custom preference", async () => {
    stubBridge({ dark: true });
    vi.mocked(invoke).mockResolvedValue(undefined);
    await setTheme("warm");
    vi.clearAllMocks();

    refreshSystemTheme();

    expect(getThemeState().base).toBe("warm");
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });
});

describe("boot pre-application and the no-rollback stance (themes.md §4.4)", () => {
  it("writes data-theme and the dark class before the first render", async () => {
    stubBridge();
    const doc = stubDocument();
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "get_setting" && keyOf(args) === THEME_SETTING_KEY) return "night";
      return null;
    });

    await applyPersistedTheme();

    expect(doc.dataset.theme).toBe("night");
    expect(doc.toggle).toHaveBeenCalledWith("dark", true);
    expect(doc.dataset.reducedMotion).toBe("false");
  });

  it("applies a persisted custom theme as base table + inline variables", async () => {
    stubBridge();
    const doc = stubDocument();
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "get_setting" && keyOf(args) === THEME_SETTING_KEY) return "custom:sunset";
      if (command === "get_setting" && keyOf(args) === CUSTOM_THEMES_SETTING_KEY) {
        return JSON.stringify({ sunset: SUNSET });
      }
      return null;
    });

    await applyPersistedTheme();

    expect(doc.dataset.theme).toBe("warm");
    expect(doc.toggle).toHaveBeenCalledWith("dark", false);
    expect(doc.setProperty).toHaveBeenCalledWith("--primary", "oklch(0.59 0.137 30)");
    expect(doc.setProperty).toHaveBeenCalledWith("--radius", "0.625rem");
  });

  it("a read failure keeps the default and never throws", async () => {
    stubBridge();
    const doc = stubDocument();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockRejectedValue(new Error("the settings store is unreachable"));

    await expect(applyPersistedTheme()).resolves.toBeUndefined();

    expect(doc.dataset.theme).toBe("warm");
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("a failed persistence write never rolls the applied theme back", async () => {
    stubBridge();
    const doc = stubDocument();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "set_setting") throw new Error("the write did not land");
      return undefined;
    });

    await setTheme("stream");

    expect(doc.dataset.theme).toBe("stream");
    expect(getCurrentTheme()).toBe("stream");
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("switching back to a preset clears the custom inline variables", async () => {
    stubBridge();
    const doc = stubDocument();
    vi.mocked(invoke).mockResolvedValue(undefined);
    saveCustomTheme(SUNSET);

    await setTheme("custom:sunset");
    expect(doc.setProperty).toHaveBeenCalledWith("--primary", "oklch(0.59 0.137 30)");
    doc.setProperty.mockClear();
    doc.removeProperty.mockClear();

    await setTheme("warm");

    expect(doc.removeProperty).toHaveBeenCalledWith("--primary");
    expect(doc.setProperty).not.toHaveBeenCalled();
    expect(doc.dataset.theme).toBe("warm");
  });

  it("a dangling custom reference falls back to warm without crashing", async () => {
    stubBridge();
    const doc = stubDocument();
    vi.mocked(invoke).mockResolvedValue(null);

    await setTheme("custom:ghost");

    expect(doc.dataset.theme).toBe("warm");
    expect(getThemeState().mode).toBe("light");
  });
});

describe("the custom-theme store (themes.md §4.1 ui.theme.custom)", () => {
  it("saves a sanitized definition and persists the map", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    const stored = saveCustomTheme(SUNSET);

    expect(stored).toEqual(SUNSET);
    expect(getCustomThemes()).toEqual([SUNSET]);
    const write = invokeCalls().find(([command]) => command === "set_setting");
    expect(write).toEqual([
      "set_setting",
      { key: CUSTOM_THEMES_SETTING_KEY, value: JSON.stringify({ sunset: SUNSET }) },
    ]);
  });

  it("refuses a definition without a usable id (warned, not thrown)", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    expect(saveCustomTheme({ name: "no id", base: "warm" })).toBeNull();
    expect(saveCustomTheme(null)).toBeNull();
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it("editing the active custom theme re-applies the document immediately", async () => {
    stubBridge();
    const doc = stubDocument();
    vi.mocked(invoke).mockResolvedValue(undefined);
    saveCustomTheme(SUNSET);
    await setTheme("custom:sunset");
    doc.setProperty.mockClear();

    saveCustomTheme({ ...SUNSET, overrides: { accentHue: 200 } });

    expect(doc.setProperty).toHaveBeenCalledWith("--primary", "oklch(0.59 0.137 200)");
  });

  it("deleting the active theme falls back to its base and persists the fallback", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);
    saveCustomTheme({ ...SUNSET, base: "night" });
    await setTheme("custom:sunset");
    vi.clearAllMocks();

    expect(deleteCustomTheme("sunset")).toBe(true);

    expect(getCurrentTheme()).toBe("night");
    expect(getCustomThemes()).toEqual([]);
    expect(invokeCalls()).toContainEqual([
      "set_setting",
      { key: THEME_SETTING_KEY, value: "night" },
    ]);
  });

  it("deleting an unknown id answers false without side effects", () => {
    expect(deleteCustomTheme("ghost")).toBe(false);
  });

  it("imports and exports the same §3.2 shape (isomorphic round trip)", () => {
    const text = JSON.stringify(SUNSET);
    const result = importCustomThemeJSON(text);
    expect(result.ok).toBe(true);
    if (result.ok) expect(result.theme).toEqual(SUNSET);

    const exported = exportCustomThemeJSON("sunset");
    expect(exported).not.toBeNull();
    expect(JSON.parse(exported!)).toEqual(SUNSET);
    expect(importCustomThemeJSON(exported!)).toEqual({ ok: true, theme: SUNSET });
  });

  it("corrupt imports answer a stable code and store nothing", () => {
    expect(importCustomThemeJSON("{oops")).toEqual({ ok: false, error: "corrupt_json" });
    expect(importCustomThemeJSON("[]")).toEqual({ ok: false, error: "corrupt_json" });
    expect(importCustomThemeJSON("42")).toEqual({ ok: false, error: "corrupt_json" });
    expect(getCustomThemes()).toEqual([]);
  });

  it("an import without an id gets a deterministic free one", () => {
    const first = importCustomThemeJSON(JSON.stringify({ base: "warm", overrides: {} }));
    const second = importCustomThemeJSON(JSON.stringify({ base: "night", overrides: {} }));
    expect(first.ok && first.theme.id).toBe("custom-1");
    expect(second.ok && second.theme.id).toBe("custom-2");
  });

  it("boot drops corrupt entries from the persisted map but keeps the good ones", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "get_setting" && keyOf(args) === CUSTOM_THEMES_SETTING_KEY) {
        return JSON.stringify({ sunset: SUNSET, broken: null, weird: 42 });
      }
      return null;
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);

    await applyPersistedTheme();

    expect(getCustomThemes()).toEqual([SUNSET]);
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });
});

describe("reduced motion, channel B (themes.md §4.1 / design-language §4.2)", () => {
  it("on kills immediately and persists; off keeps even against a reduced OS", async () => {
    stubBridge({ reduced: true });
    const doc = stubDocument();
    vi.mocked(invoke).mockResolvedValue(undefined);

    await setReduceMotion("on");
    expect(doc.dataset.reducedMotion).toBe("true");
    expect(getReduceMotionPreference()).toBe("on");

    await setReduceMotion("off");
    expect(doc.dataset.reducedMotion).toBe("false");

    expect(invokeCalls()).toContainEqual([
      "set_setting",
      { key: REDUCE_MOTION_SETTING_KEY, value: "off" },
    ]);
  });

  it("system follows the OS channel and re-resolves on its changes", async () => {
    stubBridge({ reduced: true });
    const doc = stubDocument();
    vi.mocked(invoke).mockResolvedValue(null);

    await applyPersistedTheme();
    expect(doc.dataset.reducedMotion).toBe("true");

    stubBridge({ reduced: false });
    expect(refreshReduceMotion()).toBe(false);
    expect(doc.dataset.reducedMotion).toBe("false");
  });

  it("an illegal preference falls back to system; a failed write never rolls back", async () => {
    stubBridge();
    const doc = stubDocument();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "set_setting") throw new Error("the write did not land");
      return undefined;
    });

    await setReduceMotion("sometimes" as never);

    expect(getReduceMotionPreference()).toBe("system");
    expect(doc.dataset.reducedMotion).toBe("false");
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });
});
