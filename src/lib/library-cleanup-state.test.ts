import { describe, expect, it } from "vitest";

import type { LibraryEntryKey } from "@/lib/library-organize";
import {
  cleanupReducer,
  distinctCleanupKeys,
  initialCleanupState,
  orphanNotice,
  removalNotice,
  type CleanupNotice,
  type LibraryCleanupEvent,
} from "@/lib/library-cleanup-state";

// The cleanup pane's pure state machine (T 4.8 / FR-LB-09's test
// strategy, the `library-organize-state` pattern): the IA-05
// confirmation's lifecycle (request → confirm → succeed / refuse), the
// files-kept default, the busy and refusal faces, and the notice a
// completed cleanup leaves — pinned as events in → state out. The
// dialog is thin wiring (IPC in, events out).

/** The key of work `id`. */
function key(id: string): LibraryEntryKey {
  return { platform: "douyin", work_id: id };
}

/** Drives the reducer from the initial state, returning the final one. */
function drive(events: LibraryCleanupEvent[]): ReturnType<typeof cleanupReducer> {
  return events.reduce(cleanupReducer, initialCleanupState());
}

/** A removal request for the given works. */
function request(ids: string[]): LibraryCleanupEvent {
  return { type: "entries-remove-requested", keys: ids.map(key), source: "selection" };
}

describe("the removal confirmation (IA-05)", () => {
  it("opens on the selection with the files kept — FR-LB-09's default", () => {
    const state = drive([request(["w1", "w2"])]);
    expect(state.dialog).toEqual({
      type: "entries",
      keys: [key("w1"), key("w2")],
      source: "selection",
      deleteFiles: false,
    });
    expect(state.busy).toBe(false);
    expect(state.errorCode).toBeNull();
  });

  it("collapses duplicate keys and keeps the first-appearance order", () => {
    expect(distinctCleanupKeys([key("b"), key("a"), key("b"), key("c")])).toEqual([
      key("b"),
      key("a"),
      key("c"),
    ]);
    const state = drive([request(["w1", "w1", "w2"])]);
    expect(state.dialog?.type === "entries" && state.dialog.keys).toEqual([key("w1"), key("w2")]);
  });

  it("an empty selection never opens a confirmation", () => {
    expect(drive([request([])]).dialog).toBeNull();
  });

  it("the verify report's missing records open it with their own source", () => {
    const state = drive([
      { type: "entries-remove-requested", keys: [key("w9")], source: "missing" },
    ]);
    expect(state.dialog).toEqual({
      type: "entries",
      keys: [key("w9")],
      source: "missing",
      deleteFiles: false,
    });
  });

  it("the delete-files switch is the user's choice inside the dialog", () => {
    const state = drive([request(["w1"]), { type: "delete-files-toggled", value: true }]);
    expect(state.dialog?.type === "entries" && state.dialog.deleteFiles).toBe(true);
    const back = cleanupReducer(state, { type: "delete-files-toggled", value: false });
    expect(back.dialog?.type === "entries" && back.dialog.deleteFiles).toBe(false);
  });

  it("closing before confirming leaves everything untouched", () => {
    const state = drive([request(["w1"]), { type: "dialog-closed" }]);
    expect(state).toEqual(initialCleanupState());
  });

  it("a new request replaces the previous notice", () => {
    const landed: CleanupNotice = { type: "removed", count: 1, files: 0 };
    const state = drive([
      request(["w1"]),
      { type: "confirm-started" },
      { type: "confirm-succeeded", notice: landed },
      request(["w2"]),
    ]);
    expect(state.notice).toBeNull();
    expect(state.dialog?.type === "entries" && state.dialog.keys).toEqual([key("w2")]);
  });
});

describe("the confirm run (busy → succeed / refuse)", () => {
  it("confirming sets busy, and a success closes the dialog with the notice", () => {
    const notice: CleanupNotice = { type: "removed", count: 3, files: 3 };
    const state = drive([
      request(["w1", "w2", "w3"]),
      { type: "confirm-started" },
      { type: "confirm-succeeded", notice },
    ]);
    expect(state.dialog).toBeNull();
    expect(state.busy).toBe(false);
    expect(state.errorCode).toBeNull();
    expect(state.notice).toEqual(notice);
  });

  it("while busy the dialog cannot be closed, re-confirmed, or toggled", () => {
    const busy = drive([request(["w1"]), { type: "confirm-started" }]);
    expect(busy.busy).toBe(true);
    expect(cleanupReducer(busy, { type: "dialog-closed" })).toBe(busy);
    expect(cleanupReducer(busy, { type: "confirm-started" })).toBe(busy);
    expect(cleanupReducer(busy, { type: "delete-files-toggled", value: true })).toBe(busy);
  });

  it("a refusal keeps the dialog open with its code — the target and the files choice survive", () => {
    const state = drive([
      request(["w1"]),
      { type: "delete-files-toggled", value: true },
      { type: "confirm-started" },
      { type: "confirm-failed", code: "file_locked" },
    ]);
    expect(state.busy).toBe(false);
    expect(state.errorCode).toBe("file_locked");
    expect(state.dialog).toEqual({
      type: "entries",
      keys: [key("w1")],
      source: "selection",
      deleteFiles: true,
    });
    // Reading the reason is not a dismissal: only cancel closes.
    const retried = cleanupReducer(cleanupReducer(state, { type: "confirm-started" }), {
      type: "confirm-failed",
      code: "entry_not_found",
    });
    expect(retried.errorCode).toBe("entry_not_found");
    expect(retried.dialog).not.toBeNull();
  });

  it("a second confirmation clears the previous refusal", () => {
    const state = drive([
      request(["w1"]),
      { type: "confirm-failed", code: "disk_error" },
      { type: "confirm-started" },
    ]);
    expect(state.errorCode).toBeNull();
    expect(state.busy).toBe(true);
  });

  it("the notice is dismissed by its own event only", () => {
    const notice: CleanupNotice = { type: "orphan-deleted", count: 2, directory: "douyin/a/w" };
    const state = drive([{ type: "notice-dismissed" }, { type: "confirm-succeeded", notice }]);
    expect(state.notice).toEqual(notice);
    expect(cleanupReducer(state, { type: "notice-dismissed" }).notice).toBeNull();
  });
});

describe("the orphan deletion confirmation", () => {
  it("opens on the group with the count the report gave", () => {
    const state = drive([
      { type: "orphan-delete-requested", directory: "douyin/a/post/w1", fileCount: 2 },
    ]);
    expect(state.dialog).toEqual({
      type: "orphan",
      directory: "douyin/a/post/w1",
      fileCount: 2,
    });
  });

  it("the files switch does not apply to an orphan deletion", () => {
    const state = drive([
      { type: "orphan-delete-requested", directory: "d", fileCount: 1 },
      { type: "delete-files-toggled", value: true },
    ]);
    expect(state.dialog).toEqual({ type: "orphan", directory: "d", fileCount: 1 });
  });

  it("events without a dialog are no-ops", () => {
    const initial = initialCleanupState();
    expect(cleanupReducer(initial, { type: "dialog-closed" })).toBe(initial);
    expect(cleanupReducer(initial, { type: "confirm-started" })).toBe(initial);
    expect(cleanupReducer(initial, { type: "confirm-failed", code: "x" })).toBe(initial);
    expect(cleanupReducer(initial, { type: "delete-files-toggled", value: true })).toBe(initial);
  });
});

describe("the notices", () => {
  it("a removal notice carries the count and the files that went with it", () => {
    expect(removalNotice({ removed: 3, links_removed: 2, files_deleted: 0 }, 3)).toEqual({
      type: "removed",
      count: 3,
      files: 0,
    });
    expect(removalNotice({ removed: 2, links_removed: 0, files_deleted: 5 }, 2)).toEqual({
      type: "removed",
      count: 2,
      files: 5,
    });
  });

  it("an orphan notice carries the directory and its file count", () => {
    expect(orphanNotice({ files_deleted: 4 }, "douyin/a/w")).toEqual({
      type: "orphan-deleted",
      count: 4,
      directory: "douyin/a/w",
    });
  });
});
