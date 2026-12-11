import { afterEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import {
  cleanupErrorCode,
  cleanupErrorKey,
  deleteLibraryOrphan,
  normalizeCleanupOutcome,
  normalizeOrphanDeletion,
  removeLibraryEntries,
} from "@/lib/library-cleanup";

// The cleanup wrappers' own contract (T 4.8 / FR-LB-09): every command
// crosses the invoke seam with the Rust command's argument names, the
// answers normalize defensively (a hostile payload — missing or
// malformed counts — never throws), and a refusal surfaces as the stable
// code the UI maps its copy from. The invoke seam is mocked (the
// `library-organize` suite's precedent).

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const KEY = { platform: "douyin", work_id: "w1" };

afterEach(() => {
  vi.clearAllMocks();
});

describe("the removal command", () => {
  it("crosses the seam with the entries and the files choice, and answers the outcome", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ removed: 2, links_removed: 3, files_deleted: 2 });
    await expect(
      removeLibraryEntries([KEY, { platform: "douyin", work_id: "w2" }], true),
    ).resolves.toEqual({ removed: 2, links_removed: 3, files_deleted: 2 });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("remove_library_entries", {
      entries: [KEY, { platform: "douyin", work_id: "w2" }],
      deleteFiles: true,
    });
  });

  it("the files-kept variant passes the choice through unchanged", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ removed: 1, links_removed: 0, files_deleted: 0 });
    await expect(removeLibraryEntries([KEY], false)).resolves.toEqual({
      removed: 1,
      links_removed: 0,
      files_deleted: 0,
    });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("remove_library_entries", {
      entries: [KEY],
      deleteFiles: false,
    });
  });

  it("a refusal surfaces as its stable code", async () => {
    vi.mocked(invoke).mockRejectedValueOnce({ code: "file_locked", message: "sharing violation" });
    const failure = await removeLibraryEntries([KEY], true).catch((error: unknown) => error);
    expect(cleanupErrorCode(failure)).toBe("file_locked");
  });

  it("a rejection without a code reads as the generic disk failure", () => {
    expect(cleanupErrorCode(new Error("no bridge"))).toBe("disk_error");
    expect(cleanupErrorCode({ code: "unknown", message: "" })).toBe("disk_error");
    expect(cleanupErrorCode({ code: "entry_not_found", message: "" })).toBe("entry_not_found");
  });
});

describe("the orphan deletion command", () => {
  it("crosses the seam with the directory and answers the count", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ files_deleted: 3 });
    await expect(deleteLibraryOrphan("douyin/a/post/w1")).resolves.toEqual({ files_deleted: 3 });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("delete_library_orphan", {
      directory: "douyin/a/post/w1",
    });
  });
});

describe("hostile answers never throw", () => {
  it("a removal outcome without its counts reads as zeros", () => {
    expect(normalizeCleanupOutcome(undefined)).toEqual({
      removed: 0,
      links_removed: 0,
      files_deleted: 0,
    });
    expect(normalizeCleanupOutcome(null)).toEqual({
      removed: 0,
      links_removed: 0,
      files_deleted: 0,
    });
    expect(normalizeCleanupOutcome({})).toEqual({ removed: 0, links_removed: 0, files_deleted: 0 });
  });

  it("malformed counts and extra fields are contained", () => {
    expect(
      normalizeCleanupOutcome({
        removed: "many",
        links_removed: -1,
        files_deleted: Number.NaN,
        extra: true,
      }),
    ).toEqual({ removed: 0, links_removed: 0, files_deleted: 0 });
    expect(normalizeCleanupOutcome({ removed: 5, links_removed: 2, files_deleted: 1 })).toEqual({
      removed: 5,
      links_removed: 2,
      files_deleted: 1,
    });
  });

  it("an orphan deletion without its count reads as zero", () => {
    expect(normalizeOrphanDeletion({})).toEqual({ files_deleted: 0 });
    expect(normalizeOrphanDeletion("deleted")).toEqual({ files_deleted: 0 });
    expect(normalizeOrphanDeletion({ files_deleted: 2 })).toEqual({ files_deleted: 2 });
  });

  it("a hostile answer crossing the seam still resolves", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({});
    await expect(removeLibraryEntries([KEY], false)).resolves.toEqual({
      removed: 0,
      links_removed: 0,
      files_deleted: 0,
    });
    vi.mocked(invoke).mockResolvedValueOnce(null);
    await expect(deleteLibraryOrphan("d")).resolves.toEqual({ files_deleted: 0 });
  });
});

describe("the refusal codes map to their copy keys", () => {
  it("each engine code has its own copy, and an unknown code falls back", () => {
    expect(cleanupErrorKey("entry_not_found")).toBe("library.cleanup.errors.entry_not_found");
    expect(cleanupErrorKey("empty_selection")).toBe("library.cleanup.errors.empty_selection");
    expect(cleanupErrorKey("file_locked")).toBe("library.cleanup.errors.file_locked");
    expect(cleanupErrorKey("orphan_invalid")).toBe("library.cleanup.errors.orphan_invalid");
    expect(cleanupErrorKey("disk_error")).toBe("library.cleanup.errors.failed");
    expect(cleanupErrorKey("something-new")).toBe("library.cleanup.errors.failed");
  });
});
