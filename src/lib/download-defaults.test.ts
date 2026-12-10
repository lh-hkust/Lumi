import { invoke } from "@tauri-apps/api/core";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  DOWNLOAD_SETTING_KEYS,
  effectiveNamingTemplate,
  effectiveQuality,
  effectiveSwitch,
  loadDownloadDefaults,
  readContentSwitch,
  readNamingTemplate,
  readQuality,
  writeContentSwitch,
  writeNamingTemplate,
  writeQuality,
} from "@/lib/download-defaults";
import { freshInstallOptions } from "@/lib/acquisition";

// The global download defaults' typed bindings (T U.15, the data half of
// ruling A1): the loader must answer exactly what the engine's own read
// path (`SettingsOptionsSource::defaults`) would sample — per-key
// tolerance, the quality spelling, the blank-template rule — because the
// library page seeds its session options from this answer and the J1/J2/J5
// flows freeze those options into every task.
//
// The invoke seam is mocked; the bridge guard is driven through stubbed
// globals (this environment carries no window by default — the guard's
// own no-bridge lane).

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** Stubs the Tauri bridge. */
function stubBridge(): void {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
}

/** One call to the mocked invoke, shaped (command, args) for assertions. */
type InvokeCall = [string, Record<string, unknown>];

function invokeCalls(): InvokeCall[] {
  return vi
    .mocked(invoke)
    .mock.calls.map((call) => [String(call[0]), (call[1] ?? {}) as Record<string, unknown>]);
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the engine keys' frontend twin", () => {
  it("spells the seven keys the engine's `options::setting_keys` reads", () => {
    // The Rust integration suite pins this file against the engine's
    // constants; this table is the readable mirror on this side.
    expect(DOWNLOAD_SETTING_KEYS).toEqual({
      video: "download.video",
      cover: "download.cover",
      music: "download.music",
      avatar: "download.avatar",
      metadata_json: "download.metadata_json",
      quality: "download.quality",
      naming_template: "download.naming_template",
    });
  });
});

describe("effective values mirror the engine's tolerant reads", () => {
  it("a switch: a stored boolean stands, anything else is the fallback", () => {
    expect(effectiveSwitch(true, false)).toBe(true);
    expect(effectiveSwitch(false, true)).toBe(false);
    expect(effectiveSwitch(null, true)).toBe(true);
    expect(effectiveSwitch(undefined, false)).toBe(false);
  });

  it("quality: blank / `highest` (any case) → the highest tier; a named tier is trimmed", () => {
    expect(effectiveQuality(null)).toBe("highest");
    expect(effectiveQuality("")).toBe("highest");
    expect(effectiveQuality("   ")).toBe("highest");
    expect(effectiveQuality("Highest")).toBe("highest");
    expect(effectiveQuality("HIGHEST")).toBe("highest");
    expect(effectiveQuality(" 720p ")).toBe("720p");
    expect(effectiveQuality("1080p")).toBe("1080p");
  });

  it("naming template: blank degrades to the default template, a value stands verbatim", () => {
    expect(effectiveNamingTemplate(null)).toBe("{date}_{title}_{id}");
    expect(effectiveNamingTemplate("  ")).toBe("{date}_{title}_{id}");
    expect(effectiveNamingTemplate(" {id}_{title} ")).toBe(" {id}_{title} ");
  });
});

describe("loadDownloadDefaults", () => {
  it("answers the fresh-install snapshot without the Tauri bridge and never invokes", async () => {
    await expect(loadDownloadDefaults()).resolves.toEqual(freshInstallOptions());
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it("reads all seven rows and answers what the engine would sample", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command, raw) => {
      const args = (raw ?? {}) as Record<string, unknown>;
      const key = String(args?.key);
      if (command === "get_setting_bool") {
        return key === DOWNLOAD_SETTING_KEYS.video ? false : true;
      }
      if (command === "get_setting") {
        return key === DOWNLOAD_SETTING_KEYS.quality ? "720p" : "{author}/{id}";
      }
      throw new Error(`unexpected command ${command}`);
    });

    const defaults = await loadDownloadDefaults();

    expect(defaults.switches).toEqual({
      video: false,
      cover: true,
      music: true,
      avatar: true,
      metadata_json: true,
    });
    expect(defaults.quality).toBe("720p");
    expect(defaults.naming_template).toBe("{author}/{id}");
    // The listing filters are per-task drawer settings — never global.
    expect(defaults.listing).toEqual(freshInstallOptions().listing);

    const reads = invokeCalls().map(([command, args]) => [command, args.key]);
    expect(reads).toEqual(
      expect.arrayContaining([
        ["get_setting_bool", "download.video"],
        ["get_setting_bool", "download.cover"],
        ["get_setting_bool", "download.music"],
        ["get_setting_bool", "download.avatar"],
        ["get_setting_bool", "download.metadata_json"],
        ["get_setting", "download.quality"],
        ["get_setting", "download.naming_template"],
      ]),
    );
  });

  it("unset rows keep the fresh-install defaults (FR-DL-08-A1)", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(null);

    await expect(loadDownloadDefaults()).resolves.toEqual(freshInstallOptions());
  });

  it("an unreadable (corrupted) row falls back to that key's default — the journey is never blocked", async () => {
    stubBridge();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    vi.mocked(invoke).mockImplementation(async (command, raw) => {
      const args = (raw ?? {}) as Record<string, unknown>;
      // The typed read of a corrupted boolean row rejects loudly.
      if (command === "get_setting_bool" && args?.key === DOWNLOAD_SETTING_KEYS.cover) {
        throw new Error("type mismatch: expected boolean, found maybe");
      }
      return command === "get_setting_bool" ? false : null;
    });

    const defaults = await loadDownloadDefaults();

    expect(defaults.switches.cover).toBe(false);
    // The other rows still answer: one bad row never poisons the rest.
    expect(defaults.switches.video).toBe(false);
    expect(warn).toHaveBeenCalled();
  });

  it("normalizes the stored quality and template the way the engine does", async () => {
    stubBridge();
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "get_setting_bool") return null;
      return command === "get_setting" ? "   " : null;
    });

    const defaults = await loadDownloadDefaults();

    expect(defaults.quality).toBe("highest");
    expect(defaults.naming_template).toBe("{date}_{title}_{id}");
  });
});

describe("the typed single-key reads and writes", () => {
  it("reads go through the typed commands with the engine's key", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(null);

    await readContentSwitch("cover");
    await readQuality();
    await readNamingTemplate();

    expect(invokeCalls()).toEqual([
      ["get_setting_bool", { key: "download.cover" }],
      ["get_setting", { key: "download.quality" }],
      ["get_setting", { key: "download.naming_template" }],
    ]);
  });

  it("writes use the typed setters with the engine's key and value", async () => {
    stubBridge();
    vi.mocked(invoke).mockResolvedValue(undefined);

    await writeContentSwitch("metadata_json", true);
    await writeQuality("1080p");
    await writeNamingTemplate("{date}_{id}");

    expect(invokeCalls()).toEqual([
      ["set_setting_bool", { key: "download.metadata_json", value: true }],
      ["set_setting", { key: "download.quality", value: "1080p" }],
      ["set_setting", { key: "download.naming_template", value: "{date}_{id}" }],
    ]);
  });

  it("a failed write rejects (the settings controller's revert lane), it is never swallowed", async () => {
    stubBridge();
    vi.mocked(invoke).mockRejectedValue(new Error("the settings storage task could not run"));

    await expect(writeContentSwitch("video", false)).rejects.toThrow(
      "the settings storage task could not run",
    );
  });
});
