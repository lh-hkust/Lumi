import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  INITIAL_AUTOSTART_VALUES,
  INITIAL_CLOSE_BEHAVIOR_VALUES,
  INITIAL_CLIPBOARD_LISTEN_VALUES,
  INITIAL_CONTENT_VALUES,
  INITIAL_DOWNLOAD_VALUES,
  INITIAL_NOTIFICATION_VALUES,
  appliedReducer,
  applyAutostartEnabled,
  applyBatteryIdleProtection,
  applyClipboardListen,
  applyCloseBehavior,
  applyConcurrency,
  applyContentSwitch,
  applyLibraryRoot,
  applyNamingTemplate,
  applyNotificationsEnabled,
  applyQuality,
  applyRedownloadMissing,
  canTurnOffSwitch,
  initialAppliedState,
  loadAutostartValues,
  loadClipboardListenValues,
  loadCloseBehaviorValues,
  loadContentValues,
  loadDownloadValues,
  loadNotificationValues,
  noContentSelected,
  qualityOptions,
  type ContentValues,
  type DownloadValues,
} from "@/lib/settings-sections";
import type { ContentSwitches } from "@/lib/acquisition";

// The lit-up sections' controller seam (T U.15, U15-A2's frontend half):
// every edit's read/write round trip, table-driven against a fake
// settings store behind the mocked invoke seam — the exact commands and
// keys the Rust integration suite (`tests/ipc_settings_sections.rs`)
// proves the engine reads. The contract under test: the read-back decides
// what the section shows; an edit that did not land reverts the values and
// answers a stable failure code. The Rust side of each round trip is those
// IPC tests; this side is the page's half.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

// ---------------------------------------------------------------------------
// The fake store: rows as the real `settings` table stores them
// ---------------------------------------------------------------------------

/** The naming variables the engine accepts (naming.rs's ten). */
const LEGAL_VARIABLES = new Set([
  "id",
  "title",
  "author",
  "author_id",
  "date",
  "year",
  "month",
  "day",
  "type",
  "mode",
]);

interface FakeStore {
  rows: Map<string, string>;
  /** The engine's live gate (what `get_concurrency_limit` answers). */
  liveConcurrency: number;
  /** The scheduler's live battery guard (what `get_battery_idle_protection` answers). */
  liveBatteryProtection: boolean;
  /** Every write command rejects. */
  failWrites: boolean;
  /** Writes resolve without storing (the read-back mismatch lane). */
  dropWrites: boolean;
  /** `set_concurrency_limit` resolves without moving the live gate. */
  gateStuck: boolean;
  /** `preview_naming` fails with a non-template error. */
  previewDown: boolean;
  pickedDirectory: string | null;
  pickerThrows: boolean;
}

let store: FakeStore;

/** Installs the fake store behind the mocked invoke. */
function installStore(): void {
  store = {
    rows: new Map(),
    liveConcurrency: 3,
    liveBatteryProtection: true,
    failWrites: false,
    dropWrites: false,
    gateStuck: false,
    previewDown: false,
    pickedDirectory: null,
    pickerThrows: false,
  };
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  vi.mocked(invoke).mockImplementation(async (command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    const key = typeof args?.key === "string" ? args.key : "";
    switch (command) {
      case "get_setting":
        return store.rows.get(key) ?? null;
      case "get_setting_bool": {
        const row = store.rows.get(key);
        return row === undefined ? null : row === "1";
      }
      case "get_autostart_enabled":
        // The Rust command answers the row's value in effect (default
        // off, drifted rows off) — mirror it over the same fake row.
        return store.rows.get("autostart.enabled") === "1";
      case "set_autostart_enabled": {
        // The lockstep command: the OS registration moves first, the
        // row lands only when it landed. The fake mirrors the row half;
        // the registration-refusal lane (the command rejecting) is
        // driven by the failWrites flag like every other write.
        if (store.failWrites) throw new Error("the OS refused the login entry");
        if (!store.dropWrites) store.rows.set("autostart.enabled", args?.value ? "1" : "0");
        return undefined;
      }
      case "set_setting":
      case "set_setting_bool": {
        if (store.failWrites) throw new Error("the settings storage task could not run");
        if (!store.dropWrites) {
          store.rows.set(
            key,
            command === "set_setting_bool" ? (args?.value ? "1" : "0") : String(args?.value),
          );
        }
        return undefined;
      }
      case "get_concurrency_limit":
        return store.liveConcurrency;
      case "set_concurrency_limit": {
        if (store.failWrites) throw new Error("the settings storage task could not run");
        if (!store.dropWrites) store.rows.set("download.concurrency", String(args?.value));
        if (!store.gateStuck) store.liveConcurrency = Number(args?.value);
        return undefined;
      }
      case "get_battery_idle_protection":
        // The Rust command answers the managed guard's live bit (row and
        // bit move together through the dedicated command) — mirror it.
        return store.liveBatteryProtection;
      case "set_battery_idle_protection": {
        // The dedicated command: persist the row, then flip the live
        // guard — the persist-then-flip order the Rust side runs.
        if (store.failWrites) throw new Error("the settings storage task could not run");
        if (!store.dropWrites) store.rows.set("download.battery_idle_protection", args?.value ? "1" : "0");
        if (!store.dropWrites) store.liveBatteryProtection = Boolean(args?.value);
        return undefined;
      }
      case "get_library_directory":
        return "D:\\Media\\Lumi";
      case "pick_library_directory":
        if (store.pickerThrows) throw new Error("the directory picker failed");
        return store.pickedDirectory;
      case "preview_naming": {
        if (store.previewDown) throw { code: "disk_error", message: "unreachable" };
        const template = String(args?.template);
        const names = [...template.matchAll(/\{([^{}]*)\}/g)].map((match) => match[1]);
        if (!names.includes("id") || names.some((name) => !LEGAL_VARIABLES.has(name))) {
          throw { code: "invalid_naming_template", message: "invalid naming template" };
        }
        return {
          relative_path: `douyin/sample_author/${template.replace(/\{id\}/g, "w1")}`,
          full_path: `D:\\Media\\Lumi\\douyin\\sample_author\\w1`,
          work_base: "w1",
        };
      }
      default:
        throw new Error(`unexpected command ${command}`);
    }
  });
}

beforeEach(() => {
  // The failure lanes warn on purpose; keep their expected noise out of the run log.
  vi.spyOn(console, "warn").mockImplementation(() => undefined);
  installStore();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  vi.restoreAllMocks();
});

/** One call to the mocked invoke, shaped (command, args). */
function calls(): [string, Record<string, unknown>][] {
  return vi
    .mocked(invoke)
    .mock.calls.map((call) => [String(call[0]), (call[1] ?? {}) as Record<string, unknown>]);
}

/** The content values of a fresh install. */
function freshContent(): ContentValues {
  return {
    ...INITIAL_CONTENT_VALUES,
    templatePreview: "douyin/sample_author/2026-01-01_sample_w1",
  };
}

const ALL_OFF: ContentSwitches = {
  video: false,
  cover: false,
  music: false,
  avatar: false,
  metadata_json: false,
};

// ---------------------------------------------------------------------------
// Loads
// ---------------------------------------------------------------------------

describe("the sections' loads", () => {
  it("the download section reads the live gate, the two switches, and the library location", async () => {
    store.liveConcurrency = 5;
    store.rows.set("download.redownload_missing", "1");
    store.liveBatteryProtection = false;

    await expect(loadDownloadValues()).resolves.toEqual({
      concurrency: 5,
      redownloadMissing: true,
      batteryIdleProtection: false,
      libraryDirectory: "D:\\Media\\Lumi",
      pendingLibraryRoot: null,
    });
  });

  it("the download section reads the battery guard's live default (on) for an unset row", async () => {
    // A fresh store: no row, the guard answers the rule's default (on) —
    // the same default the Rust side initializes from a missing row.
    const values = await loadDownloadValues();
    expect(values.batteryIdleProtection).toBe(true);
  });

  it("the content section reads the persisted defaults plus the saved template's preview", async () => {
    store.rows.set("download.cover", "1");
    store.rows.set("download.naming_template", "{date}_{author}_{id}");

    const values = await loadContentValues();

    expect(values.switches.cover).toBe(true);
    expect(values.namingTemplate).toBe("{date}_{author}_{id}");
    expect(values.templatePreview).toBe("douyin/sample_author/{date}_{author}_w1");
  });

  it("a saved template the engine rejects shows no preview rather than a wrong one", async () => {
    store.rows.set("download.naming_template", "{bogus}_{id}");

    const values = await loadContentValues();

    expect(values.namingTemplate).toBe("{bogus}_{id}");
    expect(values.templatePreview).toBeNull();
  });

  it("the general section reads the stored close behavior, defaulting to hide", async () => {
    await expect(loadCloseBehaviorValues()).resolves.toEqual({ closeBehavior: "hide" });

    store.rows.set("shell.close_behavior", "exit");
    await expect(loadCloseBehaviorValues()).resolves.toEqual({ closeBehavior: "exit" });
  });

  it("the general section reads the stored clipboard-listen switch, defaulting to on", async () => {
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: true });

    store.rows.set("clipboard.listen_enabled", "0");
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: false });
  });
});

// ---------------------------------------------------------------------------
// The download section's applies
// ---------------------------------------------------------------------------

describe("applyConcurrency (TSK-05: persist, move the live gate, read back)", () => {
  it("a legal limit lands: the command carries the number and the values in effect follow", async () => {
    const outcome = await applyConcurrency(INITIAL_DOWNLOAD_VALUES, 5);

    expect(outcome).toEqual({ ok: true, values: { ...INITIAL_DOWNLOAD_VALUES, concurrency: 5 } });
    expect(calls()).toEqual([
      ["set_concurrency_limit", { value: 5 }],
      ["get_concurrency_limit", {}],
    ]);
  });

  it("a refused command reverts to the limit still in effect", async () => {
    store.failWrites = true;

    const outcome = await applyConcurrency(INITIAL_DOWNLOAD_VALUES, 5);

    expect(outcome).toEqual({
      ok: false,
      values: { ...INITIAL_DOWNLOAD_VALUES, concurrency: 3 },
      error: "save_failed",
    });
  });

  it("a write that did not move the live gate is a failure — the shown limit is the engine's", async () => {
    store.gateStuck = true;

    const outcome = await applyConcurrency(INITIAL_DOWNLOAD_VALUES, 7);

    expect(outcome).toMatchObject({ ok: false, error: "save_failed" });
    expect(outcome).toEqual({
      ok: false,
      values: { ...INITIAL_DOWNLOAD_VALUES, concurrency: 3 },
      error: "save_failed",
    });
  });

  it("an out-of-range value is refused before any IPC", async () => {
    for (const illegal of [0, 9, -1, 2.5, Number.NaN]) {
      const outcome = await applyConcurrency(INITIAL_DOWNLOAD_VALUES, illegal);
      expect(outcome).toMatchObject({ ok: false, error: "save_failed" });
    }
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });
});

describe("applyRedownloadMissing", () => {
  it("writes the switch through the typed boolean command and reads it back", async () => {
    const current: DownloadValues = { ...INITIAL_DOWNLOAD_VALUES, concurrency: 4 };
    const outcome = await applyRedownloadMissing(current, true);

    expect(outcome).toEqual({ ok: true, values: { ...current, redownloadMissing: true } });
    expect(calls()).toEqual([
      ["set_setting_bool", { key: "download.redownload_missing", value: true }],
      ["get_setting_bool", { key: "download.redownload_missing" }],
    ]);
  });

  it("a write that did not land reverts the switch to the stored value", async () => {
    store.dropWrites = true;

    const outcome = await applyRedownloadMissing(INITIAL_DOWNLOAD_VALUES, true);

    expect(outcome).toEqual({
      ok: false,
      values: { ...INITIAL_DOWNLOAD_VALUES, redownloadMissing: false },
      error: "save_failed",
    });
  });
});

describe("applyBatteryIdleProtection (TSK-10: persist-then-flip, read the live guard back)", () => {
  it("a flip lands through the dedicated command and the live guard's read-back follows", async () => {
    const current: DownloadValues = { ...INITIAL_DOWNLOAD_VALUES, concurrency: 4 };
    const outcome = await applyBatteryIdleProtection(current, false);

    expect(outcome).toEqual({
      ok: true,
      values: { ...current, batteryIdleProtection: false },
    });
    expect(calls()).toEqual([
      ["set_battery_idle_protection", { value: false }],
      ["get_battery_idle_protection", {}],
    ]);
    // The persist half landed too: the row and the live bit moved together.
    expect(store.rows.get("download.battery_idle_protection")).toBe("0");
  });

  it("a rejected write reverts the switch to the guard's live value", async () => {
    store.failWrites = true;

    const outcome = await applyBatteryIdleProtection(INITIAL_DOWNLOAD_VALUES, false);

    expect(outcome).toEqual({
      ok: false,
      // The guard never moved (persist-then-flip: a failed write leaves
      // both the stored bit and the live flag untouched).
      values: { ...INITIAL_DOWNLOAD_VALUES, batteryIdleProtection: true },
      error: "save_failed",
    });
  });

  it("a write that did not move the live guard is a failure — the shown switch is the guard's", async () => {
    store.dropWrites = true;

    const outcome = await applyBatteryIdleProtection(INITIAL_DOWNLOAD_VALUES, false);

    expect(outcome).toEqual({
      ok: false,
      values: { ...INITIAL_DOWNLOAD_VALUES, batteryIdleProtection: true },
      error: "save_failed",
    });
  });
});

// ---------------------------------------------------------------------------
// The content section's applies
// ---------------------------------------------------------------------------

describe("the last-switch guard (the engine refuses a task with nothing to save)", () => {
  it("noContentSelected mirrors the engine's none_enabled", () => {
    expect(noContentSelected(ALL_OFF)).toBe(true);
    expect(noContentSelected({ ...ALL_OFF, metadata_json: true })).toBe(false);
  });

  it("the last enabled switch cannot be turned off; any other can", () => {
    const onlyVideo = { ...ALL_OFF, video: true };
    expect(canTurnOffSwitch(onlyVideo, "video")).toBe(false);
    expect(canTurnOffSwitch(onlyVideo, "cover")).toBe(true);
    expect(canTurnOffSwitch({ ...onlyVideo, cover: true }, "video")).toBe(true);
  });

  it("turning off the last enabled switch is refused before any IPC", async () => {
    const current: ContentValues = { ...freshContent(), switches: { ...ALL_OFF, video: true } };

    const outcome = await applyContentSwitch(current, "video", false);

    expect(outcome).toEqual({ ok: false, values: current, error: "no_content_selected" });
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });
});

describe("applyContentSwitch", () => {
  it("a switch lands: the typed boolean write, then the engine's tolerant read-back", async () => {
    const current = freshContent();

    const outcome = await applyContentSwitch(current, "cover", true);

    expect(outcome).toEqual({
      ok: true,
      values: { ...current, switches: { ...current.switches, cover: true } },
    });
    expect(calls()).toEqual([
      ["set_setting_bool", { key: "download.cover", value: true }],
      ["get_setting_bool", { key: "download.cover" }],
    ]);
  });

  it("a rejected write keeps the current switches", async () => {
    store.failWrites = true;
    const current = freshContent();

    const outcome = await applyContentSwitch(current, "cover", true);

    expect(outcome).toEqual({ ok: false, values: current, error: "save_failed" });
  });

  it("a write that did not land reverts to the stored switch", async () => {
    store.dropWrites = true;
    const current = freshContent();

    const outcome = await applyContentSwitch(current, "cover", true);

    expect(outcome).toEqual({
      ok: false,
      values: { ...current, switches: { ...current.switches, cover: false } },
      error: "save_failed",
    });
  });

  it("a no-op edit (the value already in effect) writes nothing", async () => {
    const current = freshContent();

    await expect(applyContentSwitch(current, "video", true)).resolves.toEqual({
      ok: true,
      values: current,
    });
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });
});

describe("applyQuality", () => {
  it("persists the normalized spelling and reads it back", async () => {
    const current = freshContent();

    const outcome = await applyQuality(current, "1080p");

    expect(outcome).toEqual({ ok: true, values: { ...current, quality: "1080p" } });
    expect(calls()).toEqual([
      ["set_setting", { key: "download.quality", value: "1080p" }],
      ["get_setting", { key: "download.quality" }],
    ]);
  });

  it("normalizes like the engine: `Highest` is stored as `highest`", async () => {
    const outcome = await applyQuality(freshContent(), "Highest");

    expect(outcome).toMatchObject({ ok: true, values: { quality: "highest" } });
    expect(store.rows.get("download.quality")).toBe("highest");
  });

  it("a rejected write keeps the current quality", async () => {
    store.failWrites = true;
    const current = { ...freshContent(), quality: "720p" };

    await expect(applyQuality(current, "1080p")).resolves.toEqual({
      ok: false,
      values: current,
      error: "save_failed",
    });
  });
});

describe("applyNamingTemplate (validate, then persist, then read back)", () => {
  it("a legal template is validated by the engine, saved, and its preview becomes the section's", async () => {
    const current = freshContent();

    const outcome = await applyNamingTemplate(current, " {date}_{author}_{id} ");

    expect(outcome).toEqual({
      ok: true,
      values: {
        ...current,
        namingTemplate: "{date}_{author}_{id}",
        templatePreview: "douyin/sample_author/{date}_{author}_w1",
      },
    });
    expect(calls()).toEqual([
      ["preview_naming", { template: "{date}_{author}_{id}", sample: null }],
      ["set_setting", { key: "download.naming_template", value: "{date}_{author}_{id}" }],
      ["get_setting", { key: "download.naming_template" }],
    ]);
  });

  it("a blank template is refused and nothing is written", async () => {
    const current = freshContent();

    await expect(applyNamingTemplate(current, "   ")).resolves.toEqual({
      ok: false,
      values: current,
      error: "required",
    });
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });

  it.each([
    ["an unknown variable", "{date}_{bogus}_{id}"],
    ["a template without {id}", "{date}_{title}"],
  ])(
    "an illegal template (%s) is refused by the engine and nothing is written",
    async (_case, template) => {
      const current = freshContent();

      const outcome = await applyNamingTemplate(current, template);

      expect(outcome).toEqual({ ok: false, values: current, error: "invalid_naming_template" });
      expect(
        calls().some(([command]) => command.startsWith("set_setting")),
        "no write may follow a refused template",
      ).toBe(false);
    },
  );

  it("an unreachable preview is a save failure, never a persisted unvalidated template", async () => {
    store.previewDown = true;

    const outcome = await applyNamingTemplate(freshContent(), "{date}_{id}");

    expect(outcome).toMatchObject({ ok: false, error: "save_failed" });
    expect(store.rows.has("download.naming_template")).toBe(false);
  });

  it("a rejected write keeps the current template", async () => {
    store.failWrites = true;
    const current = freshContent();

    await expect(applyNamingTemplate(current, "{date}_{id}")).resolves.toEqual({
      ok: false,
      values: current,
      error: "save_failed",
    });
  });
});

// ---------------------------------------------------------------------------
// The general section's apply
// ---------------------------------------------------------------------------

describe("applyCloseBehavior (FR-SH-02)", () => {
  it("persists the choice and reads back the value the shell will read at the next close", async () => {
    const outcome = await applyCloseBehavior(INITIAL_CLOSE_BEHAVIOR_VALUES, "exit");

    expect(outcome).toEqual({ ok: true, values: { closeBehavior: "exit" } });
    expect(calls()).toEqual([
      ["set_setting", { key: "shell.close_behavior", value: "exit" }],
      ["get_setting", { key: "shell.close_behavior" }],
    ]);
  });

  it("a rejected write keeps the current behavior", async () => {
    store.failWrites = true;

    await expect(applyCloseBehavior(INITIAL_CLOSE_BEHAVIOR_VALUES, "exit")).resolves.toEqual({
      ok: false,
      values: { closeBehavior: "hide" },
      error: "save_failed",
    });
  });

  it("a write that did not land reverts to the stored behavior", async () => {
    store.dropWrites = true;

    const outcome = await applyCloseBehavior(INITIAL_CLOSE_BEHAVIOR_VALUES, "exit");

    expect(outcome).toMatchObject({ ok: false, error: "save_failed" });
    expect(outcome).toEqual({ ok: false, values: { closeBehavior: "hide" }, error: "save_failed" });
  });
});

// ---------------------------------------------------------------------------
// The notifications section (T 4.2, FR-SH-12)
// ---------------------------------------------------------------------------

describe("the notifications section's switch (FR-SH-12)", () => {
  it("reads the stored switch, and the documented default (on) while it is unset", async () => {
    await expect(loadNotificationValues()).resolves.toEqual({ enabled: true });
    store.rows.set("notifications.enabled", "0");
    await expect(loadNotificationValues()).resolves.toEqual({ enabled: false });
    expect(calls()).toEqual([
      ["get_setting_bool", { key: "notifications.enabled" }],
      ["get_setting_bool", { key: "notifications.enabled" }],
    ]);
  });

  it("persists the switch and reads back the value the shell will read at the next run terminal", async () => {
    const outcome = await applyNotificationsEnabled(INITIAL_NOTIFICATION_VALUES, false);

    expect(outcome).toEqual({ ok: true, values: { enabled: false } });
    expect(calls()).toEqual([
      ["set_setting_bool", { key: "notifications.enabled", value: false }],
      ["get_setting_bool", { key: "notifications.enabled" }],
    ]);
  });

  it("a rejected write keeps the switch where it was, with the failure code", async () => {
    store.failWrites = true;

    await expect(applyNotificationsEnabled(INITIAL_NOTIFICATION_VALUES, false)).resolves.toEqual({
      ok: false,
      values: { enabled: true },
      error: "save_failed",
    });
  });

  it("a write that did not land reverts to the stored switch", async () => {
    store.rows.set("notifications.enabled", "0");
    store.dropWrites = true;

    await expect(applyNotificationsEnabled({ enabled: false }, true)).resolves.toEqual({
      ok: false,
      values: { enabled: false },
      error: "save_failed",
    });
  });

  it("hostile answers degrade to the default: a rejected read, and a row that is not a boolean", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("the settings storage task could not run"));
    await expect(loadNotificationValues()).resolves.toEqual({ enabled: true });

    vi.mocked(invoke).mockResolvedValueOnce("yes" as never);
    await expect(loadNotificationValues()).resolves.toEqual({ enabled: true });
  });
});

// ---------------------------------------------------------------------------
// The general section's clipboard-listen switch (T 4.1, FR-SH-03)
// ---------------------------------------------------------------------------

describe("the general section's clipboard-listen switch (FR-SH-03)", () => {
  it("reads the stored switch, and the documented default (on) while it is unset", async () => {
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: true });
    store.rows.set("clipboard.listen_enabled", "0");
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: false });
    expect(calls()).toEqual([
      ["get_setting_bool", { key: "clipboard.listen_enabled" }],
      ["get_setting_bool", { key: "clipboard.listen_enabled" }],
    ]);
  });

  it("persists the switch through the same typed boolean command the shell's listener reads", async () => {
    const outcome = await applyClipboardListen(INITIAL_CLIPBOARD_LISTEN_VALUES, false);

    expect(outcome).toEqual({ ok: true, values: { listen: false } });
    expect(calls()).toEqual([
      ["set_setting_bool", { key: "clipboard.listen_enabled", value: false }],
      ["get_setting_bool", { key: "clipboard.listen_enabled" }],
    ]);
  });

  it("a rejected write keeps the switch where it was, with the failure code", async () => {
    store.failWrites = true;

    await expect(applyClipboardListen(INITIAL_CLIPBOARD_LISTEN_VALUES, false)).resolves.toEqual({
      ok: false,
      values: { listen: true },
      error: "save_failed",
    });
  });

  it("a write that did not land reverts to the stored switch", async () => {
    store.rows.set("clipboard.listen_enabled", "0");
    store.dropWrites = true;

    await expect(applyClipboardListen({ listen: false }, true)).resolves.toEqual({
      ok: false,
      values: { listen: false },
      error: "save_failed",
    });
  });

  it("hostile answers degrade to the default: a rejected read, and a row that is not a boolean", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("the settings storage task could not run"));
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: true });

    vi.mocked(invoke).mockResolvedValueOnce("nope" as never);
    await expect(loadClipboardListenValues()).resolves.toEqual({ listen: true });
  });
});

// ---------------------------------------------------------------------------
// The general section's autostart switch (T 4.4, FR-SH-07)
// ---------------------------------------------------------------------------

describe("the general section's autostart switch (FR-SH-07)", () => {
  it("reads the stored switch, and the documented default (off) while it is unset", async () => {
    await expect(loadAutostartValues()).resolves.toEqual({ enabled: false });
    store.rows.set("autostart.enabled", "1");
    await expect(loadAutostartValues()).resolves.toEqual({ enabled: true });
    expect(calls()).toEqual([
      ["get_autostart_enabled", {}],
      ["get_autostart_enabled", {}],
    ]);
  });

  it("persists the switch through the lockstep command (the registration first, the row after)", async () => {
    const outcome = await applyAutostartEnabled(INITIAL_AUTOSTART_VALUES, true);

    expect(outcome).toEqual({ ok: true, values: { enabled: true } });
    expect(calls()).toEqual([
      ["set_autostart_enabled", { value: true }],
      ["get_autostart_enabled", {}],
    ]);
    expect(store.rows.get("autostart.enabled")).toBe("1");
  });

  it("turning it off goes through the same command and clears the row", async () => {
    store.rows.set("autostart.enabled", "1");
    const outcome = await applyAutostartEnabled({ enabled: true }, false);

    expect(outcome).toEqual({ ok: true, values: { enabled: false } });
    expect(store.rows.get("autostart.enabled")).toBe("0");
  });

  it("a refused registration keeps the switch where it was, with the failure code", async () => {
    // The lockstep contract's failure half: the OS refused the login
    // entry → the command rejects → the switch reverts, the stored row
    // keeps the value that is really in effect.
    store.failWrites = true;

    await expect(applyAutostartEnabled(INITIAL_AUTOSTART_VALUES, true)).resolves.toEqual({
      ok: false,
      values: { enabled: false },
      error: "save_failed",
    });
    expect(store.rows.get("autostart.enabled")).toBeUndefined();
  });

  it("a write that did not land reverts to the stored switch", async () => {
    store.rows.set("autostart.enabled", "0");
    store.dropWrites = true;

    await expect(applyAutostartEnabled({ enabled: true }, true)).resolves.toEqual({
      ok: false,
      values: { enabled: false },
      error: "save_failed",
    });
  });

  it("hostile answers degrade to the default (off): a rejected read, and a non-boolean answer", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("the autostart task could not run"));
    await expect(loadAutostartValues()).resolves.toEqual({ enabled: false });

    vi.mocked(invoke).mockResolvedValueOnce("yes" as never);
    await expect(loadAutostartValues()).resolves.toEqual({ enabled: false });
  });
});

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

describe("qualityOptions", () => {
  it("offers the fixed tiers, and the stored spelling itself when it is not one of them", () => {
    expect(qualityOptions("highest")).toEqual(["highest", "1080p", "720p", "540p"]);
    expect(qualityOptions("4k")).toEqual(["highest", "1080p", "720p", "540p", "4k"]);
  });
});

// ---------------------------------------------------------------------------
// The applied-state reducer
// ---------------------------------------------------------------------------

describe("appliedReducer", () => {
  const initial = initialAppliedState(INITIAL_DOWNLOAD_VALUES);

  it("starts busy and unloaded — no control acts on unknown values", () => {
    expect(initial).toEqual({
      values: INITIAL_DOWNLOAD_VALUES,
      busy: true,
      loaded: false,
      error: null,
    });
  });

  it("loaded: the values arrive, the section unlocks, any older failure clears", () => {
    const failing: typeof initial = { ...initial, busy: false, loaded: true, error: "save_failed" };
    expect(
      appliedReducer(failing, {
        type: "loaded",
        values: { ...INITIAL_DOWNLOAD_VALUES, concurrency: 6 },
      }),
    ).toEqual({
      values: { ...INITIAL_DOWNLOAD_VALUES, concurrency: 6 },
      busy: false,
      loaded: true,
      error: null,
    });
  });

  it("apply-started: the request shows optimistically, the section locks, the failure clears", () => {
    const next = { ...INITIAL_DOWNLOAD_VALUES, concurrency: 8 };
    const settled: typeof initial = { ...initial, busy: false, loaded: true, error: "save_failed" };

    expect(appliedReducer(settled, { type: "apply-started", values: next })).toEqual({
      values: next,
      busy: true,
      loaded: true,
      error: null,
    });
  });

  it("apply-settled: the values in effect unlock the section — with the failure, or without one", () => {
    const inFlight: typeof initial = { ...initial, busy: true, loaded: true };
    const reverted = { ...INITIAL_DOWNLOAD_VALUES, concurrency: 2 };

    expect(
      appliedReducer(inFlight, { type: "apply-settled", values: reverted, error: "save_failed" }),
    ).toEqual({ values: reverted, busy: false, loaded: true, error: "save_failed" });
    expect(
      appliedReducer(inFlight, { type: "apply-settled", values: reverted, error: null }),
    ).toEqual({
      values: reverted,
      busy: false,
      loaded: true,
      error: null,
    });
  });

  it("the state is never mutated", () => {
    const before = JSON.stringify(initial);
    appliedReducer(initial, { type: "loaded", values: INITIAL_DOWNLOAD_VALUES });
    appliedReducer(initial, {
      type: "apply-settled",
      values: INITIAL_DOWNLOAD_VALUES,
      error: "save_failed",
    });
    expect(JSON.stringify(initial)).toBe(before);
  });
});

describe("applyLibraryRoot", () => {
  it("normal: the picker resolves a path and persists it", async () => {
    store.pickedDirectory = "E:\\MyLibrary";
    const current: DownloadValues = {
      ...INITIAL_DOWNLOAD_VALUES,
      libraryDirectory: "D:\\Media\\Lumi",
      pendingLibraryRoot: null,
    };
    const outcome = await applyLibraryRoot(current);
    expect(outcome.ok).toBe(true);
    expect(outcome.values.pendingLibraryRoot).toBe("E:\\MyLibrary");
    expect(store.rows.get("library.root")).toBe("E:\\MyLibrary");
  });

  it("hostile: the picker throws, the field keeps its value", async () => {
    store.pickerThrows = true;
    const current: DownloadValues = {
      ...INITIAL_DOWNLOAD_VALUES,
      libraryDirectory: "D:\\Media\\Lumi",
      pendingLibraryRoot: null,
    };
    const outcome = await applyLibraryRoot(current);
    expect(outcome.ok).toBe(true);
    expect(outcome.values.pendingLibraryRoot).toBeNull();
    expect(store.rows.get("library.root")).toBeUndefined();
  });

  it("restore: pending root matches live root, no pending note", async () => {
    store.pickedDirectory = "D:\\Media\\Lumi";
    const current: DownloadValues = {
      ...INITIAL_DOWNLOAD_VALUES,
      libraryDirectory: "D:\\Media\\Lumi",
      pendingLibraryRoot: null,
    };
    const outcome = await applyLibraryRoot(current);
    expect(outcome.ok).toBe(true);
    expect(outcome.values.pendingLibraryRoot).toBe("D:\\Media\\Lumi");
    expect(outcome.values.pendingLibraryRoot).toBe(outcome.values.libraryDirectory);
  });

  it("cancel: picker returns null, no change", async () => {
    store.pickedDirectory = null;
    const current: DownloadValues = {
      ...INITIAL_DOWNLOAD_VALUES,
      libraryDirectory: "D:\\Media\\Lumi",
      pendingLibraryRoot: null,
    };
    const outcome = await applyLibraryRoot(current);
    expect(outcome.ok).toBe(true);
    expect(outcome.values.pendingLibraryRoot).toBeNull();
    expect(store.rows.get("library.root")).toBeUndefined();
  });
});
