import { describe, expect, it } from "vitest";

import type { ImportReport, RestoreOffer, VerifyReport } from "@/lib/recovery";
import {
  initialRestoreState,
  initialVerifyState,
  pendingOrphans,
  restoreReducer,
  verifyReducer,
  type RestoreEvent,
  type RestoreState,
  type VerifyEvent,
  type VerifyState,
} from "@/lib/recovery-state";

// The recovery flows' pure state machines (T 3.9's test strategy, the
// `library-browse-state` suite's pattern): fixture answers drive the
// J6 restore machine (offer → import → report → close) and the verify
// machine (verify → report → disposal), pinned as events in → state
// out. The dialogs are thin wiring (IPC in, events out).

/** A fixture detection answer. */
function offer(available: boolean): RestoreOffer {
  return {
    available,
    manifest_path: available ? "D:\\collections\\manifest.jsonl" : null,
  };
}

/** A fixture import report (J6 step 3). */
function importReport(overrides: Partial<ImportReport> = {}): ImportReport {
  return {
    manifest_path: "D:\\collections\\manifest.jsonl",
    imported: 3,
    skipped: 0,
    bad_lines: [3, 6],
    matched_files: 4,
    missing_files: [
      {
        platform: "douyin",
        work_id: "2",
        author_name: "Author A",
        path: "douyin/author-a_sec-1/post/w2/v2_cover.jpg",
      },
    ],
    ...overrides,
  };
}

/** A fixture verify report (FR-LB-08). */
function verifyReport(overrides: Partial<VerifyReport> = {}): VerifyReport {
  return {
    entries_checked: 3,
    files_checked: 4,
    missing: [
      { platform: "douyin", work_id: "2", author_name: "Author A", files: ["douyin/a/b.mp4"] },
    ],
    size_mismatches: [
      {
        platform: "douyin",
        work_id: "3",
        path: "douyin/author-a_sec-1/post/w3/v3.mp4",
        listed: 12,
        found: 5,
      },
    ],
    orphans: [
      {
        directory: "douyin/author-b_sec-2/post/2024-01-02_orphan_999",
        files: ["douyin/author-b_sec-2/post/2024-01-02_orphan_999/999.mp4"],
      },
    ],
    ...overrides,
  };
}

/** Drives the restore reducer from the initial state. */
function driveRestore(events: RestoreEvent[]): RestoreState {
  return events.reduce(restoreReducer, initialRestoreState());
}

/** Drives the verify reducer from the initial state. */
function driveVerify(events: VerifyEvent[]): VerifyState {
  return events.reduce(verifyReducer, initialVerifyState());
}

describe("the restore state machine (J6)", () => {
  it("stays hidden until the detection offers the fork", () => {
    // The non-available detection (no manifest, a non-empty library,
    // or dismissed) never opens the dialog.
    const state = driveRestore([{ type: "offer-shown", offer: offer(false) }]);
    expect(state.phase).toBe("hidden");
  });

  it("walks the J6 journey: offer → import → report → close", () => {
    const state = driveRestore([
      { type: "offer-shown", offer: offer(true) },
      { type: "restore-started" },
      { type: "import-resolved", report: importReport() },
    ]);
    // Step 1: the fork carried the detected manifest path.
    expect(state.phase).toBe("report");
    expect(state.offer?.manifest_path).toContain("manifest.jsonl");
    // Step 3: the report landed with its counts.
    expect(state.report?.imported).toBe(3);
    expect(state.report?.bad_lines).toEqual([3, 6]);
    expect(state.report?.missing_files).toHaveLength(1);
    // Step 4: closing resets (the parent refreshes on the way out).
    const closed = restoreReducer(state, { type: "closed" });
    expect(closed.phase).toBe("hidden");
    expect(closed.report).toBeNull();
  });

  it("maps the import failure to the error phase with the stable code", () => {
    const state = driveRestore([
      { type: "offer-shown", offer: offer(true) },
      { type: "restore-started" },
      { type: "import-failed", code: "manifest_missing" },
    ]);
    expect(state.phase).toBe("error");
    expect(state.errorCode).toBe("manifest_missing");
  });

  it("closes on fresh start without touching the switch knowledge", () => {
    const state = driveRestore([
      { type: "offer-shown", offer: offer(true) },
      { type: "redownload-loaded", value: true },
      { type: "fresh-started" },
    ]);
    expect(state.phase).toBe("hidden");
    // the loaded switch value survives
    expect(state.redownloadLoaded).toBe(true);
  });

  it("the redownload switch renders the persisted value once loaded", () => {
    // FB-03: the switch starts on the default, lands on the stored
    // value, and follows the user's toggles.
    let state = driveRestore([{ type: "offer-shown", offer: offer(true) }]);
    expect(state.redownloadLoaded).toBe(false);
    state = restoreReducer(state, { type: "redownload-loaded", value: true });
    expect(state.redownload).toBe(true);
    expect(state.redownloadLoaded).toBe(true);
    state = restoreReducer(state, { type: "redownload-toggled", value: false });
    expect(state.redownload).toBe(false);
  });
});

describe("the verify state machine (FR-LB-08)", () => {
  it("walks verify → report and closes on ignore without side effects", () => {
    const state = driveVerify([
      { type: "verify-started" },
      { type: "verify-resolved", report: verifyReport() },
    ]);
    expect(state.phase).toBe("report");
    expect(state.report?.missing).toHaveLength(1);
    expect(state.report?.orphans).toHaveLength(1);
    const closed = verifyReducer(state, { type: "closed" });
    expect(closed.phase).toBe("hidden");
    expect(closed.registeredDirs).toEqual([]);
  });

  it("maps the verify failure to the error phase", () => {
    const state = driveVerify([
      { type: "verify-started" },
      { type: "verify-failed", code: "disk_error" },
    ]);
    expect(state.phase).toBe("error");
    expect(state.errorCode).toBe("disk_error");
  });

  it("the redownload action sets the notice and it survives a re-verify", () => {
    // H1's semantics: redownload = the switch write; the missing rows stay
    // (the works re-collect at the next task execution), so the
    // notice persists across re-verifies until then.
    let state = driveVerify([
      { type: "verify-started" },
      { type: "verify-resolved", report: verifyReport() },
      { type: "redownload-resolved" },
    ]);
    expect(state.redownloadDone).toBe(true);
    state = verifyReducer(state, { type: "verify-started" });
    expect(state.phase).toBe("verifying");
    // the notice survives the re-verify
    expect(state.redownloadDone).toBe(true);
    state = verifyReducer(state, { type: "verify-resolved", report: verifyReport() });
    expect(state.redownloadDone).toBe(true);
  });

  it("registers orphans one by one: busy row, done badge, no dupes", () => {
    let state = driveVerify([
      { type: "verify-started" },
      { type: "verify-resolved", report: verifyReport() },
    ]);
    const directory = "douyin/author-b_sec-2/post/2024-01-02_orphan_999";
    state = verifyReducer(state, { type: "orphan-register-started", directory });
    expect(state.registering).toBe(directory);
    state = verifyReducer(state, { type: "orphan-register-resolved", directory });
    expect(state.registering).toBeNull();
    expect(state.registeredDirs).toEqual([directory]);
    // A repeat resolution never duplicates the row.
    state = verifyReducer(state, { type: "orphan-register-resolved", directory });
    expect(state.registeredDirs).toEqual([directory]);
    // pendingOrphans drops the registered group.
    expect(pendingOrphans(state)).toEqual([]);
  });

  it("a failed registration surfaces the inline action error", () => {
    let state = driveVerify([
      { type: "verify-started" },
      { type: "verify-resolved", report: verifyReport() },
    ]);
    const directory = "douyin/author-b_sec-2/post/2024-01-02_orphan_999";
    state = verifyReducer(state, { type: "orphan-register-started", directory });
    state = verifyReducer(state, {
      type: "orphan-register-failed",
      directory,
      code: "orphan_shape",
    });
    expect(state.registering).toBeNull();
    // the row stays actionable
    expect(state.registeredDirs).toEqual([]);
    expect(state.actionErrorCode).toBe("orphan_shape");
  });

  it("the batch registration flags busy and clears it at the end", () => {
    let state = driveVerify([
      { type: "verify-started" },
      { type: "verify-resolved", report: verifyReport() },
      { type: "register-all-started" },
    ]);
    expect(state.registerAllBusy).toBe(true);
    state = verifyReducer(state, { type: "register-all-resolved" });
    expect(state.registerAllBusy).toBe(false);
  });
});
