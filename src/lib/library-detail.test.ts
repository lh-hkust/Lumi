import { afterEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import {
  displayLocation,
  fileStateOf,
  galleryFilesOf,
  libraryEntryDetail,
  libraryMediaSrc,
  normalizeEntry,
  presenceOf,
  previewFilesOf,
  previewKindOf,
  videoFileOf,
  workDirOf,
  type LibraryEntryDto,
  type StoredFilePresence,
} from "@/lib/library";
import {
  detailReducer,
  initialDetailState,
  pagesOf,
  previewOf,
  type DetailEvent,
  type DetailState,
} from "@/lib/library-detail-state";

// The detail panel's pure layer (T U.17b / FR-LB-12): the binding's
// contract at the invoke seam, the entry helpers that decide what the
// panel previews (the gallery's pages ↔ the file list, FR-LB-12-A2), the
// missing-state classification (FR-LB-12-A3), the media URL the `<video>`
// loads, and the state machine behind the panel (stale answers, the
// not-found and failed branches, the pager).

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/** An entry from its file paths (sizes equal, the order kept). */
function entryOf(paths: string[], overrides: Partial<LibraryEntryDto> = {}): LibraryEntryDto {
  return normalizeEntry({
    platform: "douyin",
    work_id: "w1",
    author_name: "author",
    media_type: "video",
    recorded_at: "2026-12-01T00:00:00Z",
    files: paths.map((path) => ({ path, size: 10 })),
    ...overrides,
  });
}

const VIDEO_ENTRY = entryOf(["douyin/a/post/w1/w1.mp4", "douyin/a/post/w1/w1_cover.jpg"]);

/** A collected gallery: five pictures and the cover that duplicates the first. */
const GALLERY_PATHS = [
  "douyin/a/post/w2/w2_cover.jpg",
  "douyin/a/post/w2/w2_1.jpg",
  "douyin/a/post/w2/w2_2.jpg",
  "douyin/a/post/w2/w2_3.jpg",
  "douyin/a/post/w2/w2_4.jpg",
  "douyin/a/post/w2/w2_5.jpg",
];
const GALLERY_ENTRY = entryOf(GALLERY_PATHS, {
  work_id: "w2",
  media_type: "image_gallery",
});

/** Every file present, at its recorded size. */
const ALL_PRESENT: StoredFilePresence[] = GALLERY_PATHS.map((path) => ({
  path,
  listed_size: 10,
  on_disk_size: 10,
}));

/** The presence list with the given paths gone from disk. */
function without(...gone: string[]): StoredFilePresence[] {
  return ALL_PRESENT.map((file) =>
    gone.includes(file.path) ? { ...file, on_disk_size: null } : file,
  );
}

// ---------------------------------------------------------------------------
// The binding's contract
// ---------------------------------------------------------------------------

describe("libraryEntryDetail crosses the invoke seam with the Rust argument names", () => {
  it("asks for one entry by its key and normalizes the answer", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockResolvedValueOnce({
      entry: { platform: "douyin", work_id: "w1", author_name: "author", files: [] },
      files: [{ path: "a.mp4", listed_size: 3, on_disk_size: null }, { path: "b.jpg" }],
    });

    const answer = await libraryEntryDetail({ platform: "douyin", work_id: "w1" });

    expect(vi.mocked(invoke)).toHaveBeenCalledWith("library_entry_detail", {
      platform: "douyin",
      workId: "w1",
    });
    // The entry runs through the browse normalizer; a row without a
    // size reads as 0, a row without an on-disk size as missing.
    expect(answer.entry.media_type).toBe("video");
    expect(answer.files).toEqual([
      { path: "a.mp4", listed_size: 3, on_disk_size: null },
      { path: "b.jpg", listed_size: 0, on_disk_size: null },
    ]);
  });

  it("lets the not-found code through for the panel's own branch", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockRejectedValueOnce({ code: "entry_not_found", message: "gone" });

    await expect(libraryEntryDetail({ platform: "douyin", work_id: "w404" })).rejects.toEqual({
      code: "entry_not_found",
      message: "gone",
    });
  });

  it("fails readably without the bridge instead of inventing an entry", async () => {
    vi.stubGlobal("window", {});
    await expect(libraryEntryDetail({ platform: "douyin", work_id: "w1" })).rejects.toMatchObject({
      code: "disk_error",
    });
    expect(vi.mocked(invoke)).not.toHaveBeenCalled();
  });
});

describe("libraryMediaSrc addresses the media scheme the way convertFileSrc does", () => {
  it("uses the http form on Windows and the scheme form elsewhere", () => {
    const path = "douyin/author/post/w1/w1.mp4";
    expect(libraryMediaSrc(path, true)).toBe(
      "http://library-media.localhost/douyin%2Fauthor%2Fpost%2Fw1%2Fw1.mp4",
    );
    expect(libraryMediaSrc(path, false)).toBe(
      "library-media://localhost/douyin%2Fauthor%2Fpost%2Fw1%2Fw1.mp4",
    );
  });

  it("escapes a non-ASCII directory into one opaque segment", () => {
    const url = new URL(libraryMediaSrc("douyin/a-1/post/w1/w1.mp4", true));
    expect(decodeURIComponent(url.pathname.slice(1))).toBe("douyin/a-1/post/w1/w1.mp4");
    // One opaque segment: no separator survives the escaping.
    expect(url.pathname.slice(1)).not.toContain("/");
  });
});

// ---------------------------------------------------------------------------
// What the panel previews — FR-LB-12-A2's pages ↔ file list
// ---------------------------------------------------------------------------

describe("the preview files follow the entry's file list", () => {
  it("FR-LB-12-A2: a five-picture gallery has exactly five pages, in manifest order", () => {
    expect(galleryFilesOf(GALLERY_ENTRY)).toEqual([
      "douyin/a/post/w2/w2_1.jpg",
      "douyin/a/post/w2/w2_2.jpg",
      "douyin/a/post/w2/w2_3.jpg",
      "douyin/a/post/w2/w2_4.jpg",
      "douyin/a/post/w2/w2_5.jpg",
    ]);
    expect(galleryFilesOf(GALLERY_ENTRY)).toHaveLength(5);
  });

  it("the cover is a page only when it is the sole picture", () => {
    expect(galleryFilesOf(entryOf(["d/w3/w3_cover.jpg"]))).toEqual(["d/w3/w3_cover.jpg"]);
    expect(galleryFilesOf(entryOf(["d/w3/w3_cover.png", "d/w3/w3.png"]))).toEqual(["d/w3/w3.png"]);
  });

  it("a video entry previews its first video file and no page", () => {
    expect(videoFileOf(VIDEO_ENTRY)).toBe("douyin/a/post/w1/w1.mp4");
    expect(previewKindOf(VIDEO_ENTRY)).toBe("video");
    expect(previewFilesOf(VIDEO_ENTRY)).toEqual(["douyin/a/post/w1/w1.mp4"]);
    expect(previewKindOf(GALLERY_ENTRY)).toBe("gallery");
    expect(previewKindOf(entryOf(["d/w/w_data.json", "d/w/w_music.mp3"]))).toBe("none");
    expect(previewFilesOf(entryOf([]))).toEqual([]);
  });

  it("the work directory is the first file's directory", () => {
    expect(workDirOf(VIDEO_ENTRY)).toBe("douyin/a/post/w1");
    expect(workDirOf(entryOf(["root.mp4"]))).toBeNull();
    expect(workDirOf(entryOf([]))).toBeNull();
  });

  it("the shown location follows the library root's separator style", () => {
    // A Windows root reads as one backslash path.
    expect(displayLocation("D:\\Library\\collections\\", "douyin/a/post/w1")).toBe(
      "D:\\Library\\collections\\douyin\\a\\post\\w1",
    );
    // A POSIX root as one slash path.
    expect(displayLocation("/home/me/collections", "douyin/a/post/w1")).toBe(
      "/home/me/collections/douyin/a/post/w1",
    );
    // Without a known root, the root-relative directory stands alone.
    expect(displayLocation(null, "douyin/a/post/w1")).toBe("douyin/a/post/w1");
  });
});

// ---------------------------------------------------------------------------
// FR-LB-12-A3 — the missing-state classification
// ---------------------------------------------------------------------------

describe("presenceOf classifies an entry's files", () => {
  it("reads as unknown until the presence arrives", () => {
    expect(presenceOf(null, GALLERY_ENTRY)).toBe("unknown");
  });

  it("intact when every file is on disk", () => {
    expect(presenceOf(ALL_PRESENT, GALLERY_ENTRY)).toBe("intact");
  });

  it("FR-LB-12-A3: missing when every previewable file is gone", () => {
    // Only the cover survives: nothing can be previewed.
    const coverOnly = without(
      "douyin/a/post/w2/w2_1.jpg",
      "douyin/a/post/w2/w2_2.jpg",
      "douyin/a/post/w2/w2_3.jpg",
      "douyin/a/post/w2/w2_4.jpg",
      "douyin/a/post/w2/w2_5.jpg",
    );
    expect(presenceOf(coverOnly, GALLERY_ENTRY)).toBe("missing");
    // A video entry whose video is gone, cover still there.
    expect(
      presenceOf(
        [
          { path: "douyin/a/post/w1/w1.mp4", listed_size: 10, on_disk_size: null },
          { path: "douyin/a/post/w1/w1_cover.jpg", listed_size: 10, on_disk_size: 10 },
        ],
        VIDEO_ENTRY,
      ),
    ).toBe("missing");
  });

  it("partial when some files are gone but the preview survives", () => {
    expect(
      presenceOf(without("douyin/a/post/w2/w2_2.jpg", "douyin/a/post/w2/w2_5.jpg"), GALLERY_ENTRY),
    ).toBe("partial");
    // The cover alone gone changes nothing the preview needs.
    expect(presenceOf(without("douyin/a/post/w2/w2_cover.jpg"), GALLERY_ENTRY)).toBe("partial");
  });

  it("an entry with nothing to preview reads as missing once anything is gone", () => {
    const bare = entryOf(["d/w/w_data.json", "d/w/w_music.mp3"]);
    const presence = bare.files.map((file) => ({
      path: file.path,
      listed_size: file.size,
      on_disk_size: file.path === "d/w/w_music.mp3" ? null : file.size,
    }));
    expect(presenceOf(presence, bare)).toBe("missing");
  });

  it("fileStateOf tells missing, present and a size the record disagrees with", () => {
    expect(fileStateOf({ path: "a", listed_size: 10, on_disk_size: null })).toBe("missing");
    expect(fileStateOf({ path: "a", listed_size: 10, on_disk_size: 10 })).toBe("present");
    expect(fileStateOf({ path: "a", listed_size: 10, on_disk_size: 12 })).toBe("size-mismatch");
    // A recorded 0 is "never observed", not a claim.
    expect(fileStateOf({ path: "a", listed_size: 0, on_disk_size: 12 })).toBe("present");
  });
});

// ---------------------------------------------------------------------------
// The state machine
// ---------------------------------------------------------------------------

const KEY = { platform: "douyin", work_id: "w1" };
const opened: DetailState = detailReducer(initialDetailState(), {
  type: "opened",
  key: KEY,
  entry: VIDEO_ENTRY,
  at: 1000,
});

/** Applies a chain of events from the initial state. */
function reduce(...events: DetailEvent[]): DetailState {
  return events.reduce(detailReducer, initialDetailState());
}

describe("opening a card shows it at once and reads the files on demand", () => {
  it("renders the card's own entry while the presence is read", () => {
    expect(opened).toMatchObject({
      key: KEY,
      entry: { work_id: "w1" },
      files: null,
      status: "checking",
      page: 0,
      videoError: false,
      requestSeq: 1,
      openedAt: 1000,
      readyMs: null,
    });
    // The preview decision is already a video: the snapshot is enough.
    expect(previewOf(opened)).toBe("video");
  });

  it("lands the presence and measures how long the read took", () => {
    const ready = detailReducer(opened, {
      type: "resolved",
      seq: 1,
      at: 1064,
      detail: {
        entry: VIDEO_ENTRY,
        files: [
          { path: "douyin/a/post/w1/w1.mp4", listed_size: 10, on_disk_size: 10 },
          { path: "douyin/a/post/w1/w1_cover.jpg", listed_size: 10, on_disk_size: 10 },
        ],
      },
    });
    expect(ready.status).toBe("ready");
    expect(ready.files).toHaveLength(2);
    expect(ready.readyMs).toBe(64);
    expect(presenceOf(ready.files, ready.entry ?? VIDEO_ENTRY)).toBe("intact");
  });

  it("FR-LB-12-A3: a missing file turns the same entry into the missing preview", () => {
    const ready = detailReducer(opened, {
      type: "resolved",
      seq: 1,
      at: 1100,
      detail: {
        entry: VIDEO_ENTRY,
        files: [
          { path: "douyin/a/post/w1/w1.mp4", listed_size: 10, on_disk_size: null },
          { path: "douyin/a/post/w1/w1_cover.jpg", listed_size: 10, on_disk_size: 10 },
        ],
      },
    });
    expect(ready.status).toBe("ready");
    expect(previewOf(ready)).toBe("missing");
  });
});

describe("a stale answer never lands on a later panel", () => {
  it("ignores the previous card's answer after another card opened", () => {
    const second = detailReducer(opened, {
      type: "opened",
      key: { platform: "douyin", work_id: "w2" },
      entry: GALLERY_ENTRY,
      at: 2000,
    });
    const late = detailReducer(second, {
      type: "resolved",
      seq: 1,
      at: 2100,
      detail: { entry: VIDEO_ENTRY, files: [] },
    });
    expect(late).toBe(second);
    expect(late.entry?.work_id).toBe("w2");
    expect(late.status).toBe("checking");

    // The current request's answer does land.
    const current = detailReducer(late, {
      type: "resolved",
      seq: 2,
      at: 2200,
      detail: { entry: GALLERY_ENTRY, files: ALL_PRESENT },
    });
    expect(current.status).toBe("ready");
    expect(current.entry?.work_id).toBe("w2");
  });

  it("the request counter survives a close, so numbers are never reused", () => {
    const closed = detailReducer(opened, { type: "closed" });
    expect(closed).toEqual({ ...initialDetailState(), requestSeq: 1 });
    const reopened = detailReducer(closed, {
      type: "opened",
      key: KEY,
      entry: VIDEO_ENTRY,
      at: 3000,
    });
    expect(reopened.requestSeq).toBe(2);
    // The first opening's late answer (seq 1) is refused.
    expect(
      detailReducer(reopened, {
        type: "resolved",
        seq: 1,
        at: 3100,
        detail: { entry: VIDEO_ENTRY, files: [] },
      }),
    ).toBe(reopened);
  });

  it("an answer arriving after the close is dropped", () => {
    const closed = detailReducer(opened, { type: "closed" });
    expect(
      detailReducer(closed, {
        type: "resolved",
        seq: 1,
        at: 1100,
        detail: { entry: VIDEO_ENTRY, files: [] },
      }),
    ).toBe(closed);
  });
});

describe("the not-found and failed branches", () => {
  it("an entry that left the library shows the not-found state and keeps its title", () => {
    const gone = detailReducer(opened, { type: "not-found", seq: 1 });
    expect(gone.status).toBe("not-found");
    expect(gone.entry?.work_id).toBe("w1");
    expect(previewOf(gone)).toBe("not-found");
  });

  it("a failed read shows the failed state with its code", () => {
    const failed = detailReducer(opened, { type: "failed", seq: 1, code: "disk_error" });
    expect(failed.status).toBe("failed");
    expect(failed.errorCode).toBe("disk_error");
    expect(previewOf(failed)).toBe("failed");
  });

  it("a recheck keeps what the panel shows and reads again", () => {
    const ready = detailReducer(opened, {
      type: "resolved",
      seq: 1,
      at: 1100,
      detail: { entry: VIDEO_ENTRY, files: [] },
    });
    const again = detailReducer(ready, { type: "recheck-requested", at: 5000 });
    expect(again.status).toBe("checking");
    expect(again.entry).toBe(ready.entry);
    expect(again.files).toBe(ready.files);
    expect(again.requestSeq).toBe(2);
    // The ready-time reading measures the new read, not the time since
    // the panel opened.
    expect(again.openedAt).toBe(5000);
    expect(again.readyMs).toBeNull();
    const reread = detailReducer(again, {
      type: "resolved",
      seq: 2,
      at: 5030,
      detail: { entry: VIDEO_ENTRY, files: [] },
    });
    expect(reread.readyMs).toBe(30);
    // A second recheck while already checking is a no-op.
    expect(detailReducer(again, { type: "recheck-requested", at: 5100 })).toBe(again);
  });
});

describe("the gallery pager", () => {
  const galleryOpen: DetailState = reduce(
    { type: "opened", key: KEY, entry: GALLERY_ENTRY, at: 0 },
    { type: "resolved", seq: 1, at: 5, detail: { entry: GALLERY_ENTRY, files: ALL_PRESENT } },
  );

  it("starts on the first of five pages", () => {
    expect(pagesOf(galleryOpen)).toHaveLength(5);
    expect(galleryOpen.page).toBe(0);
    expect(previewOf(galleryOpen)).toBe("gallery");
  });

  it("steps through every page exactly once and stops at the ends", () => {
    let state = galleryOpen;
    const visited: number[] = [state.page];
    for (let step = 0; step < 6; step += 1) {
      state = detailReducer(state, { type: "page-stepped", delta: 1 });
      visited.push(state.page);
    }
    expect(visited).toEqual([0, 1, 2, 3, 4, 4, 4]);
    state = detailReducer(state, { type: "page-stepped", delta: -1 });
    expect(state.page).toBe(3);
    state = detailReducer(state, { type: "page-set", page: 0 });
    expect(state.page).toBe(0);
    state = detailReducer(state, { type: "page-stepped", delta: -1 });
    expect(state.page).toBe(0);
  });

  it("a jump is clamped into the pages there are", () => {
    expect(detailReducer(galleryOpen, { type: "page-set", page: 99 }).page).toBe(4);
    expect(detailReducer(galleryOpen, { type: "page-set", page: -3 }).page).toBe(0);
    expect(detailReducer(galleryOpen, { type: "page-set", page: 2.7 }).page).toBe(2);
  });

  it("a video entry has no pages to move", () => {
    expect(detailReducer(opened, { type: "page-stepped", delta: 1 })).toBe(opened);
  });

  it("a fresh answer with fewer pages pulls the page back in range", () => {
    const three = GALLERY_PATHS.slice(0, 3);
    const fewer = detailReducer(
      { ...galleryOpen, page: 4 },
      {
        type: "resolved",
        seq: 1,
        at: 10,
        detail: { entry: entryOf(three), files: [] },
      },
    );
    expect(pagesOf(fewer)).toHaveLength(2);
    expect(fewer.page).toBe(1);
  });
});

describe("the video's own error face", () => {
  it("remembers a media error for the entry on screen and clears it on the next opening", () => {
    const failed = detailReducer(opened, { type: "video-failed" });
    expect(failed.videoError).toBe(true);
    const next = detailReducer(failed, { type: "opened", key: KEY, entry: VIDEO_ENTRY, at: 5000 });
    expect(next.videoError).toBe(false);
    expect(detailReducer(initialDetailState(), { type: "video-failed" }).videoError).toBe(false);
  });
});
