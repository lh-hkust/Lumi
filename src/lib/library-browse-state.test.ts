import { describe, expect, it } from "vitest";

import type { LibraryEntryDto, LibraryFacets, LibraryPage } from "@/lib/library";
import {
  activeFilterCount,
  browseQuery,
  browseReducer,
  initialBrowseState,
  isEmptyLibrary,
  isNoResults,
  nextPageQuery,
  refreshQuery,
  ENTRY_REFRESH_DEBOUNCE_MS,
  LIBRARY_PAGE_SIZE,
  SEARCH_DEBOUNCE_MS,
  type LibraryBrowseEvent,
  type LibraryBrowseState,
} from "@/lib/library-browse-state";

// The L3 scenario suite (T 2.8's test strategy): fixture pages drive
// the pure browse state machine — the filter/search stacking, the
// offset pagination walk, the stale-answer guard, the empty-vs-no-
// results split, and the created-entry counter are pinned as events in
// → state out. The component is thin wiring (IPC in, events out).

/** A fixture entry (distinct work ids so appends are checkable). */
function entry(workId: string, overrides: Partial<LibraryEntryDto> = {}): LibraryEntryDto {
  const base: LibraryEntryDto = {
    platform: "douyin",
    work_id: workId,
    author_name: "Author",
    author_id: "a-1",
    title: `Work ${workId}`,
    description: null,
    published_at: 1_700_000_000,
    media_type: "video",
    mode: "post",
    recorded_at: "2026-12-02T10:00:00Z",
    files: [],
    tags: [],
    groups: [],
  };
  return { ...base, ...overrides };
}

/** A fixture query answer. */
function page(entries: LibraryEntryDto[], total = entries.length, offset = 0): LibraryPage {
  return { entries, total, offset, limit: LIBRARY_PAGE_SIZE };
}

/** Drives the reducer from the initial state, returning the final one. */
function drive(events: LibraryBrowseEvent[]): LibraryBrowseState {
  return events.reduce(browseReducer, initialBrowseState());
}

/** The facets fixture. */
const FACETS: LibraryFacets = {
  platforms: ["douyin", "tiktok"],
  authors: [{ author_id: "a-1", author_name: "Author" }],
};

describe("the first screen", () => {
  it("starts loading with the first-page query and no filters", () => {
    const state = initialBrowseState();
    expect(state.status).toBe("loading");
    expect(browseQuery(state)).toEqual({
      platform: null,
      author_id: null,
      mode: null,
      media_type: null,
      search: null,
      tags: [],
      tag_match: "any",
      group_id: null,
      offset: 0,
      limit: LIBRARY_PAGE_SIZE,
    });
    expect(nextPageQuery(state)).toBeNull();
    expect(isEmptyLibrary(state)).toBe(false);
  });
});

describe("filters and search stack into one query", () => {
  it("merges partial filter edits and resets the results", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1")]), seq: 0 },
      { type: "filters-set", filters: { platform: "douyin" } },
    ]);
    expect(state.status).toBe("loading");
    expect(state.entries).toEqual([]);
    expect(browseQuery(state)).toMatchObject({ platform: "douyin", author_id: null });

    const stacked = drive([
      { type: "filters-set", filters: { platform: "douyin" } },
      { type: "filters-set", filters: { mode: "like", mediaType: "video" } },
      { type: "search-set", search: "travel" },
    ]);
    // All four facets + the search AND-compose in one query; the two
    // organize dimensions ride along at their clear defaults.
    expect(browseQuery(stacked)).toEqual({
      platform: "douyin",
      author_id: null,
      mode: "like",
      media_type: "video",
      search: "travel",
      tags: [],
      tag_match: "any",
      group_id: null,
      offset: 0,
      limit: LIBRARY_PAGE_SIZE,
    });
    expect(stacked.requestSeq).toBe(3);
  });

  it("a no-op filter edit changes nothing (no refetch loop)", () => {
    const first = drive([{ type: "filters-set", filters: { platform: "douyin" } }]);
    const second = drive([
      { type: "filters-set", filters: { platform: "douyin" } },
      { type: "filters-set", filters: { platform: "douyin" } },
    ]);
    expect(second.requestSeq).toBe(first.requestSeq);
  });

  it("clearing a filter back to null works through the same event", () => {
    const state = drive([
      { type: "filters-set", filters: { platform: "douyin" } },
      { type: "filters-set", filters: { platform: null } },
    ]);
    expect(browseQuery(state).platform).toBeNull();
  });
});

describe("the results and the offset pagination", () => {
  it("replaces on load, tracks the count, and appends the next page", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1"), entry("w2")], 150), seq: 0 },
    ]);
    expect(state.status).toBe("ready");
    expect(state.entries).toHaveLength(2);
    expect(state.total).toBe(150);
    expect(state.hasMore).toBe(true);
    expect(nextPageQuery(state)).toMatchObject({ offset: 2, limit: LIBRARY_PAGE_SIZE });

    const appended = drive([
      { type: "results-loaded", page: page([entry("w1")], 150), seq: 0 },
      { type: "page-appended", page: page([entry("w2"), entry("w3")], 150, 1), seq: 0 },
    ]);
    expect(appended.entries.map((item) => item.work_id)).toEqual(["w1", "w2", "w3"]);
    expect(appended.nextOffset).toBe(3);
    expect(appended.hasMore).toBe(true);
  });

  it("exhausts at the total and stops offering a next page", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1"), entry("w2")], 2), seq: 0 },
    ]);
    expect(state.hasMore).toBe(false);
    expect(nextPageQuery(state)).toBeNull();
  });

  it("drops an append whose offset is not the expected next page", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1")], 150), seq: 0 },
      // A double-fired sentinel answering the same page twice.
      { type: "page-appended", page: page([entry("w2")], 150, 1), seq: 0 },
      { type: "page-appended", page: page([entry("w2")], 150, 1), seq: 0 },
    ]);
    expect(state.entries.map((item) => item.work_id)).toEqual(["w1", "w2"]);
  });

  it("ignores a stale answer from a superseded query", () => {
    const state = drive([
      { type: "filters-set", filters: { platform: "douyin" } },
      // The older, slower answer for seq 0 arrives after the change.
      { type: "results-loaded", page: page([entry("stale")]), seq: 0 },
      { type: "results-loaded", page: page([entry("fresh")]), seq: 1 },
    ]);
    expect(state.entries.map((item) => item.work_id)).toEqual(["fresh"]);
  });
});

describe("the empty-state split (feedback §3)", () => {
  it("zero matches with nothing narrowing is the empty library", () => {
    const state = drive([{ type: "results-loaded", page: page([], 0), seq: 0 }]);
    expect(isEmptyLibrary(state)).toBe(true);
    expect(isNoResults(state)).toBe(false);
  });

  it("zero matches under filters/search is the no-results state", () => {
    const narrowed = drive([
      { type: "filters-set", filters: { mode: "collect" } },
      { type: "results-loaded", page: page([], 0), seq: 1 },
    ]);
    expect(isNoResults(narrowed)).toBe(true);
    expect(isEmptyLibrary(narrowed)).toBe(false);
    expect(activeFilterCount(narrowed)).toBe(1);

    const searched = drive([
      { type: "search-set", search: "missing-keyword" },
      { type: "results-loaded", page: page([], 0), seq: 1 },
    ]);
    expect(isNoResults(searched)).toBe(true);
  });
});

describe("the created-entry feed (the auto-refresh basis)", () => {
  it("counts pending entries and the refresh clears them", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1")], 10), seq: 0 },
      { type: "entry-created" },
      { type: "entry-created" },
      { type: "entry-created" },
    ]);
    expect(state.pendingNewEntries).toBe(3);

    // The batch window elapsed → the refresh query re-pulls the loaded
    // prefix at offset 0 → results-loaded clears the counter.
    expect(refreshQuery(state)).toMatchObject({ offset: 0, limit: LIBRARY_PAGE_SIZE });
    const refreshed = drive([
      ...[],
      { type: "results-loaded", page: page([entry("w0"), entry("w1")], 11), seq: 0 },
    ]);
    expect(refreshed.pendingNewEntries).toBe(0);
  });

  it("grows the refresh depth with the loaded pages (scroll survives)", () => {
    const state = drive([
      {
        type: "results-loaded",
        page: page(
          Array.from({ length: 100 }, (_, i) => entry(`w${i}`)),
          400,
        ),
        seq: 0,
      },
      {
        type: "page-appended",
        page: page(
          Array.from({ length: 100 }, (_, i) => entry(`w${100 + i}`)),
          400,
          100,
        ),
        seq: 0,
      },
    ]);
    expect(refreshQuery(state)).toMatchObject({ offset: 0, limit: 200 });
  });
});

describe("the facets and the view", () => {
  it("loads the dropdown options without touching the results", () => {
    const state = drive([
      { type: "facets-loaded", facets: FACETS },
      { type: "view-set", view: "list" },
    ]);
    expect(state.facets).toEqual(FACETS);
    expect(state.view).toBe("list");
    expect(state.status).toBe("loading");
  });

  it("the view toggle never refetches (a local re-layout)", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1")]), seq: 0 },
      { type: "view-set", view: "list" },
      { type: "view-set", view: "list" },
    ]);
    expect(state.requestSeq).toBe(0);
  });
});

describe("the failure path", () => {
  it("records the failure while keeping the stale entries", () => {
    const state = drive([
      { type: "results-loaded", page: page([entry("w1")]), seq: 0 },
      { type: "load-failed", message: "disk_error: the library query task failed" },
    ]);
    expect(state.status).toBe("error");
    expect(state.error).toContain("disk_error");
    expect(state.entries.map((item) => item.work_id)).toEqual(["w1"]);
  });
});

describe("the timing constants", () => {
  it("keeps the spec's cadences", () => {
    // FB-02's fast feedback, the naming preview's debounce precedent,
    // and the entry-batch window (the event-side throttle).
    expect(SEARCH_DEBOUNCE_MS).toBe(200);
    expect(ENTRY_REFRESH_DEBOUNCE_MS).toBe(500);
    expect(LIBRARY_PAGE_SIZE).toBeLessThanOrEqual(200);
  });
});

// ---------------------------------------------------------------------------
// T U.17a — the organize dimensions stack onto the browse query
// ---------------------------------------------------------------------------

describe("the tag and group dimensions stack onto the browse (FR-LB-10/11)", () => {
  it("a tag filter narrows the query, canonicalizes the tag order, and counts as narrowing", () => {
    const state = drive([
      { type: "filters-set", filters: { tags: [" trips ", "guides", "trips", ""] } },
    ]);
    // Trimmed, blanks dropped, sorted: an equal set is an equal filter.
    expect(state.filters.tags).toEqual(["guides", "trips"]);
    expect(state.requestSeq).toBe(1);
    expect(browseQuery(state)).toMatchObject({
      tags: ["guides", "trips"],
      tag_match: "any",
      group_id: null,
    });
    expect(activeFilterCount(state)).toBe(1);
    // A tag browse with zero matches is the no-results state, not the
    // first-run empty library.
    expect(isNoResults({ ...state, status: "ready", total: 0 })).toBe(true);
    expect(isEmptyLibrary({ ...state, status: "ready", total: 0 })).toBe(false);
  });

  it("the same tag set in another order is the same filter (no refetch)", () => {
    const first = drive([{ type: "filters-set", filters: { tags: ["a", "b"] } }]);
    // The no-op edit answers the SAME instance (the refetch guard).
    expect(browseReducer(first, { type: "filters-set", filters: { tags: ["b", "a"] } })).toBe(
      first,
    );
  });

  it("the match mode changes the query without touching the tag set", () => {
    const state = drive([
      { type: "filters-set", filters: { tags: ["a", "b"] } },
      { type: "filters-set", filters: { tagMatch: "all" } },
    ]);
    expect(state.filters.tags).toEqual(["a", "b"]);
    expect(browseQuery(state).tag_match).toBe("all");
    expect(state.requestSeq).toBe(2);
  });

  it("a renamed tag keeps the active filter on its new name (J8 step 5 keeps the context)", () => {
    const state = drive([
      { type: "filters-set", filters: { tags: ["old", "other"] } },
      { type: "tag-renamed", from: "old", to: "new" },
    ]);
    expect(state.filters.tags).toEqual(["new", "other"]);
    expect(state.status).toBe("loading");
    // A rename of a tag that is not filtering changes nothing.
    const untouched = drive([
      { type: "filters-set", filters: { tags: ["other"] } },
      { type: "tag-renamed", from: "old", to: "new" },
    ]);
    expect(untouched.filters.tags).toEqual(["other"]);
    expect(untouched.requestSeq).toBe(1);
  });

  it("a deleted tag leaves the active filter", () => {
    const state = drive([
      { type: "filters-set", filters: { tags: ["gone", "kept"] } },
      { type: "tag-forgotten", name: "gone" },
    ]);
    expect(state.filters.tags).toEqual(["kept"]);
    expect(activeFilterCount(state)).toBe(1);
    // Forgetting a tag that is not filtering is a no-op.
    expect(
      drive([
        { type: "filters-set", filters: { tags: ["kept"] } },
        { type: "tag-forgotten", name: "gone" },
      ]).requestSeq,
    ).toBe(1);
  });

  it("browsing a group is one more filter; a deleted group returns to every entry", () => {
    const browsing = drive([{ type: "filters-set", filters: { groupId: 7 } }]);
    expect(browseQuery(browsing).group_id).toBe(7);
    expect(activeFilterCount(browsing)).toBe(1);

    const gone = organize(browsing, { type: "group-forgotten", id: 7 });
    expect(gone.filters.groupId).toBeNull();
    expect(activeFilterCount(gone)).toBe(0);
    expect(gone.status).toBe("loading");
    // Another group's deletion does not disturb the browse.
    expect(organize(browsing, { type: "group-forgotten", id: 8 })).toBe(browsing);
  });

  it("every dimension stacks: facets + tags + group + search in one query", () => {
    const state = drive([
      { type: "filters-set", filters: { platform: "douyin", mode: "post" } },
      { type: "filters-set", filters: { tags: ["a", "b"], tagMatch: "all", groupId: 3 } },
      { type: "search-set", search: "travel" },
    ]);
    expect(browseQuery(state)).toEqual({
      platform: "douyin",
      author_id: null,
      mode: "post",
      media_type: null,
      search: "travel",
      tags: ["a", "b"],
      tag_match: "all",
      group_id: 3,
      offset: 0,
      limit: LIBRARY_PAGE_SIZE,
    });
    expect(activeFilterCount(state)).toBe(5);
  });
});

/** Applies one more event to a driven state. */
function organize(state: LibraryBrowseState, event: LibraryBrowseEvent): LibraryBrowseState {
  return browseReducer(state, event);
}
