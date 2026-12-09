import { invoke } from "@tauri-apps/api/core";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  applyPersistedTheme,
  refreshSystemTheme,
  setTheme,
  THEME_SETTING_KEY,
} from "@/theme";

// T U.8 / U8-A2 (frontend half): every path that applies the content
// theme must also dispatch the `sync_window_theme` IPC command with the
// preference — boot (`applyPersistedTheme`), switch (`setTheme`, the
// settings page's lane), and the OS realignment while the preference is
// "system" (`refreshSystemTheme`). The title bar follows the same rule
// the content does; a failed window sync must never roll the UI back
// (error-silent, like the persistence write itself).
//
// The invoke seam is mocked and the bridge guard is driven through
// stubbed globals (this environment carries no window by default — the
// guard's own no-bridge lane), mirroring the library-sample-link suite.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** Stubs the Tauri bridge (plus the matchMedia the system lane reads). */
function stubBridge(): void {
  vi.stubGlobal("window", {
    __TAURI_INTERNALS__: {},
    matchMedia: vi.fn(() => ({ matches: false }) as MediaQueryList),
  });
}

/** One call to the mocked invoke, shaped (command, args) for assertions. */
type InvokeCall = [string, Record<string, unknown>];

function invokeCalls(): InvokeCall[] {
  return vi
    .mocked(invoke)
    .mock.calls.map((call) => [String(call[0]), (call[1] ?? {}) as Record<string, unknown>]);
}

describe("theme → window-chrome sync (T U.8, U8-A2's dispatch paths)", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("without the Tauri bridge a switch never invokes IPC (plain dev-server / browser lanes)", async () => {
    await setTheme("dark");
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it("a switch dispatches the chrome sync with the preference, then persists it", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    await setTheme("dark");

    // The chrome moves with the switch — dispatched before the
    // persistence write settles, so the title bar cannot lag the
    // content on a slow settings write.
    expect(invokeCalls()).toEqual([
      ["sync_window_theme", { preference: "dark" }],
      ["set_setting", { key: THEME_SETTING_KEY, value: "dark" }],
    ]);
  });

  it("boot dispatches the chrome sync with the persisted preference", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "get_setting") return "dark";
      return undefined;
    });

    await applyPersistedTheme();

    expect(invokeCalls()).toEqual([
      ["get_setting", { key: THEME_SETTING_KEY }],
      ["sync_window_theme", { preference: "dark" }],
    ]);
  });

  it("a failed chrome sync is swallowed and the switch still persists", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "sync_window_theme") {
        throw new Error("the window API hiccuped");
      }
      return undefined;
    });

    // Must resolve (not reject, no unhandled rejection) — the window
    // failure degrades the chrome only, never the UI switch.
    await expect(setTheme("light")).resolves.toBeUndefined();

    expect(invokeCalls()).toEqual([
      ["sync_window_theme", { preference: "light" }],
      ["set_setting", { key: THEME_SETTING_KEY, value: "light" }],
    ]);
  });

  it("an OS realignment while the preference is system re-syncs the chrome un-forced", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    // Establish the "system" preference (its own sync fires first).
    await setTheme("system");

    const resolved = refreshSystemTheme();

    // The stubbed matchMedia answers light, so the content resolved to
    // light — and the chrome is re-synced with the system preference
    // (un-forced: it tracks the OS change the content just picked up).
    expect(resolved).toBe("light");
    expect(invokeCalls()[invokeCalls().length - 1]).toEqual([
      "sync_window_theme",
      { preference: "system" },
    ]);
  });
});
