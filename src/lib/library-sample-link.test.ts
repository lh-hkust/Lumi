import { afterEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";
import { sampleCollectLink } from "@/lib/library";

// The typed wrapper's own contract (T U.6, the seam half of U6S-A1/A2):
// the sample link only ever comes from the IPC answer — null without
// the bridge (the plain dev-server / browser lanes), null on a
// rejected invoke (release: the command is not registered), and the
// command's answer when the dev fixture lane is on. The invoke seam is
// mocked; the bridge guard is driven through stubbed globals (this
// environment carries no window at all by default — the guard's own
// no-bridge lane). A stand-in URL: the real link never enters TS.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

describe("the sample-collect-link seam (dev-only IPC, error-silent)", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("answers null without the Tauri bridge and never invokes (plain dev-server / browser lanes)", async () => {
    await expect(sampleCollectLink()).resolves.toBeNull();
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it("returns the command's answer when the bridge is present", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockResolvedValueOnce("https://sample-lane.test/video");
    await expect(sampleCollectLink()).resolves.toBe("https://sample-lane.test/video");
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("sample_collect_link");
  });

  it("answers null when the command rejects (release lane: not registered)", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockRejectedValueOnce(new Error("command sample_collect_link not found"));
    await expect(sampleCollectLink()).resolves.toBeNull();
  });
});
