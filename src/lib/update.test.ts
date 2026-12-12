import { describe, expect, it } from "vitest";

import {
  NO_UPDATE,
  UPDATE_ERROR_CODES,
  isUpdateCheckStatus,
  normalizeUpdateCheck,
} from "@/lib/update";

// T 4.5 / FR-SH-06: the update lane's typed bindings — the normalizer's
// table (the hostile payloads collapse to the quiet answer), the code
// sets, and the status guards. The IPC round trips need the Tauri shell
// (the Rust integration suite `src-tauri/tests/updater_flow.rs` pins
// those end to end); these pin what the renderer decides on a payload.

describe("normalizeUpdateCheck", () => {
  it("keeps a genuine available payload with its version and notes", () => {
    expect(
      normalizeUpdateCheck({
        status: "available",
        version: "0.6.0",
        notes: "T 4.5 mock beta release",
      }),
    ).toEqual({ status: "available", version: "0.6.0", notes: "T 4.5 mock beta release" });
    // notes is optional-shaped: a missing or non-string notes is null.
    expect(normalizeUpdateCheck({ status: "available", version: "1.0.0" })).toEqual({
      status: "available",
      version: "1.0.0",
      notes: null,
    });
    expect(normalizeUpdateCheck({ status: "available", version: "1.0.0", notes: 7 })).toEqual({
      status: "available",
      version: "1.0.0",
      notes: null,
    });
  });

  it("every quiet status answers the frozen no-update value", () => {
    for (const status of ["up_to_date", "no_channel"] as const) {
      expect(normalizeUpdateCheck({ status })).toBe(NO_UPDATE);
    }
    expect(Object.isFrozen(NO_UPDATE)).toBe(true);
  });

  it("collapses every hostile payload to the quiet answer", () => {
    const hostile: unknown[] = [
      null,
      undefined,
      "available",
      42,
      true,
      {},
      { status: undefined },
      { status: null },
      { status: "weird" },
      { status: "AVAILABLE" },
      { status: "available", version: 42 },
      { status: "available", version: null },
      { status: "available", version: ["0.6.0"] },
      { status: "up_to_date", version: "0.9.0" },
      { status: 0, version: "0.6.0" },
    ];
    for (const payload of hostile) {
      expect(normalizeUpdateCheck(payload)).toEqual(NO_UPDATE);
    }
  });
});

describe("the code sets", () => {
  it("the error codes are the seven stable refusals", () => {
    expect(UPDATE_ERROR_CODES).toEqual([
      "update_no_channel",
      "update_check_failed",
      "update_bad_signature",
      "update_download_failed",
      "update_not_downloaded",
      "update_debug_install",
      "update_jobs_active",
    ]);
  });

  it("the check statuses are the three answers", () => {
    expect(isUpdateCheckStatus("available")).toBe(true);
    expect(isUpdateCheckStatus("up_to_date")).toBe(true);
    expect(isUpdateCheckStatus("no_channel")).toBe(true);
    for (const bad of ["", "AVAILABLE", "error", 42, null, undefined]) {
      expect(isUpdateCheckStatus(bad)).toBe(false);
    }
  });
});
