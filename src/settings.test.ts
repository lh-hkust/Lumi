import { invoke } from "@tauri-apps/api/core";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  CLOSE_BEHAVIOR_KEY,
  CLOSE_BEHAVIOR_VALUES,
  CONCURRENCY_OPTIONS,
  CONCURRENCY_SETTING_KEY,
  getCloseBehavior,
  getConcurrencyLimit,
  getLibraryDirectory,
  isCloseBehavior,
  isValidConcurrency,
  setCloseBehavior,
  setConcurrencyLimit,
} from "@/settings";

// The typed bindings T U.15 adds to the settings-page model: the
// run-concurrency pair (the engine's dedicated commands), the close-behavior
// pair (the generic string commands over the shell's `shell.close_behavior`
// row), and the read-only library location. Reads never reject (the page's
// warn-not-throw policy); the two writes reject, because the settings
// controllers turn a rejection into the section's revert-and-report lane.
//
// The invoke seam is mocked and the bridge guard is driven through stubbed
// globals (this environment carries no window by default — the guard's own
// no-bridge lane).

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** Stubs the Tauri bridge. */
function stubBridge(): void {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
}

/** One call to the mocked invoke, shaped (command, args). */
function calls(): [string, Record<string, unknown>][] {
  return vi
    .mocked(invoke)
    .mock.calls.map((call) => [String(call[0]), (call[1] ?? {}) as Record<string, unknown>]);
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the concurrency limit (TSK-05)", () => {
  it("keeps the engine's range: 1–8 are legal, nothing else is", () => {
    expect(CONCURRENCY_OPTIONS).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
    for (const legal of CONCURRENCY_OPTIONS) expect(isValidConcurrency(legal)).toBe(true);
    for (const illegal of [0, 9, -1, 2.5, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(isValidConcurrency(illegal)).toBe(false);
    }
  });

  it("addresses the engine's own settings key", () => {
    expect(CONCURRENCY_SETTING_KEY).toBe("download.concurrency");
  });

  it("reads the engine's live value", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(6);

    await expect(getConcurrencyLimit()).resolves.toBe(6);
    expect(calls()).toEqual([["get_concurrency_limit", {}]]);
  });

  it.each([
    ["without the bridge", undefined],
    ["on a null answer", null],
    ["on an out-of-range answer", 9],
    ["on a non-numeric answer", "5"],
  ])("answers the default 3 %s", async (_case, answer) => {
    if (answer !== undefined) {
      stubBridge();
      vi.mocked(invoke).mockResolvedValue(answer);
    }
    await expect(getConcurrencyLimit()).resolves.toBe(3);
  });

  it("answers the default 3 when the read rejects (warned, not thrown)", async () => {
    stubBridge();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockRejectedValue(new Error("the engine state is absent"));

    await expect(getConcurrencyLimit()).resolves.toBe(3);
    expect(warn).toHaveBeenCalled();
  });

  it("writes the limit as a number through the dedicated command", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    await setConcurrencyLimit(5);

    expect(calls()).toEqual([["set_concurrency_limit", { value: 5 }]]);
  });

  it("a refused write rejects — the caller reverts and reports", async () => {
    stubBridge();
    vi.mocked(invoke).mockRejectedValue("the concurrency limit 9 is outside the legal range");

    await expect(setConcurrencyLimit(9)).rejects.toBe(
      "the concurrency limit 9 is outside the legal range",
    );
  });
});

describe("the close behavior (FR-SH-02)", () => {
  it("recognizes the shell's two spellings", () => {
    expect(CLOSE_BEHAVIOR_VALUES).toEqual(["hide", "exit"]);
    expect(isCloseBehavior("hide")).toBe(true);
    expect(isCloseBehavior("exit")).toBe(true);
    expect(isCloseBehavior("quit")).toBe(false);
    expect(isCloseBehavior(null)).toBe(false);
  });

  it("addresses the key the shell reads at every window close", () => {
    expect(CLOSE_BEHAVIOR_KEY).toBe("shell.close_behavior");
  });

  it.each([
    ["without the bridge", undefined, "hide"],
    ["an unset row", null, "hide"],
    ["a stored hide", "hide", "hide"],
    ["a stored exit", "exit", "exit"],
    ["a spelling the shell does not recognize", "quit", "hide"],
  ])("reads the behavior in effect: %s", async (_case, stored, expected) => {
    if (stored !== undefined) {
      stubBridge();
      vi.mocked(invoke).mockResolvedValue(stored);
    }
    await expect(getCloseBehavior()).resolves.toBe(expected);
  });

  it("answers the default when the read rejects (warned, not thrown)", async () => {
    stubBridge();
    vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockRejectedValue(new Error("type mismatch"));

    await expect(getCloseBehavior()).resolves.toBe("hide");
  });

  it("persists the choice through the generic string command", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    await setCloseBehavior("exit");

    expect(calls()).toEqual([["set_setting", { key: "shell.close_behavior", value: "exit" }]]);
  });

  it("a failed write rejects — the caller reverts and reports", async () => {
    stubBridge();
    vi.mocked(invoke).mockRejectedValue(new Error("the settings storage task could not run"));

    await expect(setCloseBehavior("exit")).rejects.toThrow("could not run");
  });
});

describe("the library location (read-only)", () => {
  it("answers null without the bridge and never invokes", async () => {
    await expect(getLibraryDirectory()).resolves.toBeNull();
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it("answers the command's path", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue("D:\\Media\\Lumi");

    await expect(getLibraryDirectory()).resolves.toBe("D:\\Media\\Lumi");
    expect(calls()).toEqual([["get_library_directory", {}]]);
  });

  it("answers null when the command reports no root", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(null);

    await expect(getLibraryDirectory()).resolves.toBeNull();
  });

  it("answers null when the read rejects (warned, not thrown)", async () => {
    stubBridge();
    vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockRejectedValue(new Error("command not found"));

    await expect(getLibraryDirectory()).resolves.toBeNull();
  });
});
