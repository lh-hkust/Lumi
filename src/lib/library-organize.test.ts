import { afterEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import {
  addLibraryEntriesToGroup,
  createLibraryGroup,
  deleteLibraryGroup,
  deleteLibraryTag,
  describeLibraryEntries,
  listLibraryGroups,
  listLibraryTags,
  organizeErrorCode,
  organizeErrorKey,
  queryLibraryKeys,
  removeLibraryEntriesFromGroup,
  renameLibraryGroup,
  renameLibraryTag,
  tagLibraryEntries,
  untagLibraryEntries,
} from "@/lib/library-organize";

// The organize wrappers' own contract (T U.17a): every command crosses
// the invoke seam with the Rust command's argument names (the camelCase
// Tauri maps onto the snake_case parameters), the answers normalize
// defensively (a malformed row never throws), the listings are
// error-silent (a failed read leaves the chips empty), and the
// mutations let the refusal through as the stable code the UI maps its
// copy from. The invoke seam is mocked (the library-sample-link suite's
// precedent); the bridge guard is driven through stubbed globals.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const KEY = { platform: "douyin", work_id: "w1" };

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("the listings are error-silent and normalize their rows", () => {
  it("lists the tags, dropping malformed rows and filling missing counts", async () => {
    vi.mocked(invoke).mockResolvedValueOnce([
      { id: 1, name: "trips", entry_count: 3 },
      { id: "x", name: "malformed" },
      { id: 2, name: "guides" },
      null,
    ]);
    await expect(listLibraryTags()).resolves.toEqual([
      { id: 1, name: "trips", entry_count: 3 },
      { id: 2, name: "guides", entry_count: 0 },
    ]);
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("list_library_tags");
  });

  it("answers empty listings when the command rejects", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("no bridge"));
    await expect(listLibraryGroups()).resolves.toEqual([]);
  });

  it("normalizes the group listing the same way", async () => {
    vi.mocked(invoke).mockResolvedValueOnce([{ id: 5, name: "trips", entry_count: 2 }]);
    await expect(listLibraryGroups()).resolves.toEqual([{ id: 5, name: "trips", entry_count: 2 }]);
  });
});

describe("the membership description and the key listing", () => {
  it("describes the requested keys, filling missing dimensions", async () => {
    vi.mocked(invoke).mockResolvedValueOnce([
      { platform: "douyin", work_id: "w1", tags: ["a"], groups: [1] },
      { platform: "douyin", work_id: "w2" },
      { work_id: "no-platform" },
    ]);
    await expect(describeLibraryEntries([KEY])).resolves.toEqual([
      { platform: "douyin", work_id: "w1", tags: ["a"], groups: [1] },
      { platform: "douyin", work_id: "w2", tags: [], groups: [] },
    ]);
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("describe_library_entries", { entries: [KEY] });
  });

  it("lists the matching keys of a query, dropping malformed ones", async () => {
    vi.mocked(invoke).mockResolvedValueOnce([KEY, { platform: "douyin" }, KEY]);
    const query = {
      platform: null,
      author_id: null,
      mode: null,
      media_type: null,
      search: null,
      tags: ["a"],
      tag_match: "all" as const,
      group_id: null,
      offset: 0,
      limit: 1,
    };
    await expect(queryLibraryKeys(query)).resolves.toEqual([KEY, KEY]);
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("query_library_keys", { query });
  });
});

describe("the mutations cross the seam with the command's argument names", () => {
  it("tags and untags the listed entries", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ id: 1, name: "a", entry_count: 2 });
    await expect(tagLibraryEntries("a", [KEY])).resolves.toEqual({
      id: 1,
      name: "a",
      entry_count: 2,
    });
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("tag_library_entries", {
      name: "a",
      entries: [KEY],
    });

    await untagLibraryEntries(1, [KEY]);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("untag_library_entries", {
      tagId: 1,
      entries: [KEY],
    });
  });

  it("renames and deletes a tag", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ id: 1, name: "b", entry_count: 2 });
    await expect(renameLibraryTag(1, "b")).resolves.toMatchObject({ id: 1, name: "b" });
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("rename_library_tag", {
      tagId: 1,
      newName: "b",
    });
    await deleteLibraryTag(1);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("delete_library_tag", { tagId: 1 });
  });

  it("creates, renames, fills, empties, and deletes a group", async () => {
    vi.mocked(invoke).mockResolvedValue({ id: 7, name: "g", entry_count: 0 });
    await createLibraryGroup("g");
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("create_library_group", { name: "g" });
    await renameLibraryGroup(7, "h");
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("rename_library_group", {
      groupId: 7,
      newName: "h",
    });
    await addLibraryEntriesToGroup(7, [KEY]);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("add_library_entries_to_group", {
      groupId: 7,
      entries: [KEY],
    });
    await removeLibraryEntriesFromGroup(7, [KEY]);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("remove_library_entries_from_group", {
      groupId: 7,
      entries: [KEY],
    });
    await deleteLibraryGroup(7);
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith("delete_library_group", { groupId: 7 });
  });
});

describe("the refusal codes", () => {
  it("maps every stable code to its own copy and falls back to the generic one", () => {
    expect(organizeErrorKey("entry_not_found")).toBe("library.organize.errors.entry_not_found");
    expect(organizeErrorKey("name_taken")).toBe("library.organize.errors.name_taken");
    expect(organizeErrorKey("disk_error")).toBe("library.organize.errors.failed");
    expect(organizeErrorKey("something-new")).toBe("library.organize.errors.failed");
  });

  it("reads a command failure's stable code; anything else is the storage bucket", () => {
    expect(organizeErrorCode({ code: "name_taken", message: "x" })).toBe("name_taken");
    expect(organizeErrorCode(new Error("plain"))).toBe("disk_error");
  });

  it("lets a refusal through to the caller (the backend decides, never the wrapper)", async () => {
    vi.mocked(invoke).mockRejectedValueOnce({ code: "entry_not_found", message: "stale" });
    await expect(tagLibraryEntries("a", [KEY])).rejects.toEqual({
      code: "entry_not_found",
      message: "stale",
    });
  });
});
