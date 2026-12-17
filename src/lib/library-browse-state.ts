import type { LibraryEntryDto, LibraryFacets, LibraryQueryDto } from "@/lib/library";

/**
 * The library browse's pure state machine (T 2.8 / FR-LB-04 + 05, the
 * `journey-state` pattern): filters, the committed (debounced) search
 * keyword, the view mode, the loaded pages, the total count, and the
 * created-entry pending counter. The component is thin wiring — IPC in,
 * events out; every browse behavior (stacking, pagination, staleness,
 * the empty-vs-no-results split, the auto-refresh shape) is pinned here
 * as events in → state out.
 */

/** The lazy-load page size (the query stride; the store caps at 200). */
export const LIBRARY_PAGE_SIZE = 100;

/** The search input's debounce (ms) — the naming preview's precedent. */
export const SEARCH_DEBOUNCE_MS = 200;

/**
 * The `library_entry_created` batch-refresh window (ms) — the
 * event-side throttle: entries landing inside one window coalesce into a single
 * re-query (a burst of registrations costs one refresh, not N).
 */
export const ENTRY_REFRESH_DEBOUNCE_MS = 500;

/**
 * The maximum wait (ms) before a coalesced refresh fires regardless of
 * continued entry events (TODO-B2-03 item 1).
 */
export const ENTRY_REFRESH_MAX_WAIT_MS = 2000;

/** How several selected tags combine (FR-LB-10: union / intersection). */
export type TagMatch = "any" | "all";

/**
 * The composable filters (FR-LB-04's four facets + FR-LB-10/11's two
 * organize dimensions, T U.17a; the all-clear state = the unfiltered
 * listing). Every dimension is one more AND-composed clause of the same
 * browse query, so any of them stacks with any other.
 */
export interface BrowseFilters {
  platform: string | null;
  authorId: string | null;
  mode: string | null;
  mediaType: string | null;
  /** The tag names an entry must carry (FR-LB-10), sorted; empty = no
   * tag filter. Names, not ids: the query addresses a tag by name, which
   * is what makes a renamed tag's old name stop matching (FR-LB-10-A2). */
  tags: string[];
  /** How several `tags` combine. */
  tagMatch: TagMatch;
  /** The group whose members are being browsed (FR-LB-11); `null` =
   * every entry regardless of group. */
  groupId: number | null;
}

/** The dual view (FR-LB-04: the card grid + list dual view). */
export type BrowseView = "grid" | "list";

/** The data status: `loading` (first screen — the skeleton), `ready`
 * (results in), `error` (the load-failed copy; stale entries kept). */
export type BrowseStatus = "loading" | "ready" | "error";

/** The browse section's state. */
export interface LibraryBrowseState {
  filters: BrowseFilters;
  /** The committed keyword ("" = no search) — raw input lives in the page. */
  search: string;
  view: BrowseView;
  status: BrowseStatus;
  entries: LibraryEntryDto[];
  /** The full match count under the current filters/search. */
  total: number;
  /** The offset of the next page to append. */
  nextOffset: number;
  /** Whether more pages remain under the current query. */
  hasMore: boolean;
  /** The filter dropdowns' options (loaded once, refreshed with entries). */
  facets: LibraryFacets | null;
  /** Log-side failure detail of the last `load-failed`. */
  error: string | null;
  /** Created-entry events awaiting the batch refresh (informational). */
  pendingNewEntries: number;
  /** The query generation — stale answers (a late page from a superseded
   * filter/search) are ignored by seq mismatch, like the journey bar. */
  requestSeq: number;
  /** Whether the last load-more failed — the sentinel stops re-firing
   * and the retry button surfaces this. */
  loadMoreError: string | null;
}

/** The events the page dispatches. */
export type LibraryBrowseEvent =
  | { type: "filters-set"; filters: Partial<BrowseFilters> }
  | { type: "search-set"; search: string }
  | { type: "view-set"; view: BrowseView }
  | { type: "facets-loaded"; facets: LibraryFacets }
  | {
      type: "results-loaded";
      page: { entries: LibraryEntryDto[]; total: number; offset: number };
      seq: number;
    }
  | {
      type: "page-appended";
      page: { entries: LibraryEntryDto[]; total: number; offset: number };
      seq: number;
    }
  | { type: "load-failed"; message: string }
  | { type: "load-more-failed"; message: string }
  | { type: "load-more-retry" }
  | { type: "entry-created" }
  /** A tag was renamed (T U.17a): an active tag filter follows the tag
   * to its new name — the browse keeps its filter context (J8 step 5). */
  | { type: "tag-renamed"; from: string; to: string }
  /** A tag was deleted: it leaves the active tag filter. */
  | { type: "tag-forgotten"; name: string }
  /** A group was deleted: browsing it ends (back to every entry). */
  | { type: "group-forgotten"; id: number };

/** The initial state: first screen, grid view, no filters, loading. */
export function initialBrowseState(): LibraryBrowseState {
  return {
    filters: {
      platform: null,
      authorId: null,
      mode: null,
      mediaType: null,
      tags: [],
      tagMatch: "any",
      groupId: null,
    },
    search: "",
    view: "grid",
    status: "loading",
    entries: [],
    total: 0,
    nextOffset: 0,
    hasMore: false,
    facets: null,
    error: null,
    pendingNewEntries: 0,
    requestSeq: 0,
    loadMoreError: null,
  };
}

/** Applies one event. Pure: same state + event → same result. */
export function browseReducer(
  state: LibraryBrowseState,
  event: LibraryBrowseEvent,
): LibraryBrowseState {
  switch (event.type) {
    case "filters-set": {
      const merged = {
        ...state.filters,
        ...event.filters,
        tags: sortedTags(event.filters.tags ?? state.filters.tags),
      };
      if (shallowEqualFilters(merged, state.filters)) return state;
      return resetResults({ ...state, filters: merged, requestSeq: state.requestSeq + 1 });
    }
    case "search-set": {
      if (event.search === state.search) return state;
      return resetResults({ ...state, search: event.search, requestSeq: state.requestSeq + 1 });
    }
    case "tag-renamed": {
      if (!state.filters.tags.includes(event.from)) return state;
      return resetResults({
        ...state,
        filters: {
          ...state.filters,
          tags: sortedTags(state.filters.tags.map((tag) => (tag === event.from ? event.to : tag))),
        },
        requestSeq: state.requestSeq + 1,
      });
    }
    case "tag-forgotten": {
      if (!state.filters.tags.includes(event.name)) return state;
      return resetResults({
        ...state,
        filters: { ...state.filters, tags: state.filters.tags.filter((tag) => tag !== event.name) },
        requestSeq: state.requestSeq + 1,
      });
    }
    case "group-forgotten": {
      if (state.filters.groupId !== event.id) return state;
      return resetResults({
        ...state,
        filters: { ...state.filters, groupId: null },
        requestSeq: state.requestSeq + 1,
      });
    }
    case "view-set":
      return state.view === event.view ? state : { ...state, view: event.view };
    case "facets-loaded":
      return { ...state, facets: event.facets };
    case "results-loaded": {
      // A stale answer from a superseded query never lands (rapid
      // filter/search changes race their IPC answers).
      if (event.seq !== state.requestSeq) return state;
      const offset = event.page.offset;
      return {
        ...state,
        status: "ready",
        error: null,
        entries: event.page.entries,
        total: event.page.total,
        nextOffset: offset + event.page.entries.length,
        hasMore: offset + event.page.entries.length < event.page.total,
        pendingNewEntries: 0,
        loadMoreError: null,
      };
    }
    case "page-appended": {
      if (event.seq !== state.requestSeq) return state;
      // An append arriving after the query changed (or a duplicate
      // double-fire of the sentinel) is dropped by the offset check.
      if (event.page.offset !== state.nextOffset) return state;
      const nextOffset = event.page.offset + event.page.entries.length;
      return {
        ...state,
        status: "ready",
        error: null,
        entries: [...state.entries, ...event.page.entries],
        total: event.page.total,
        nextOffset,
        hasMore: nextOffset < event.page.total,
        loadMoreError: null,
      };
    }
    case "load-failed":
      return { ...state, status: "error", error: event.message };
    case "load-more-failed":
      // Stop the sentinel from re-firing on every intersection: set
      // hasMore=false so nextPageQuery returns null. The retry button
      // dispatches load-more-retry to re-arm the sentinel.
      return { ...state, hasMore: false, loadMoreError: event.message };
    case "load-more-retry":
      // Re-arm the sentinel: hasMore is true again if there are more pages.
      return {
        ...state,
        loadMoreError: null,
        hasMore: state.nextOffset < state.total,
      };
    case "entry-created":
      return { ...state, pendingNewEntries: state.pendingNewEntries + 1 };
  }
}

// ---------------------------------------------------------------------------
// Derived queries (what the page fetches)
// ---------------------------------------------------------------------------

/** The first-page query under the current filters/search. */
export function browseQuery(state: LibraryBrowseState): LibraryQueryDto {
  return {
    platform: state.filters.platform,
    author_id: state.filters.authorId,
    mode: state.filters.mode,
    media_type: state.filters.mediaType,
    search: state.search === "" ? null : state.search,
    tags: state.filters.tags,
    tag_match: state.filters.tagMatch,
    group_id: state.filters.groupId,
    offset: 0,
    limit: LIBRARY_PAGE_SIZE,
  };
}

/** The next page's query, or `null` when everything is loaded. */
export function nextPageQuery(state: LibraryBrowseState): LibraryQueryDto | null {
  if (!state.hasMore) return null;
  return { ...browseQuery(state), offset: state.nextOffset };
}

/**
 * The auto-refresh query (a `library_entry_created` batch landed):
 * offset 0 with the loaded depth — the refresh replaces the loaded
 * prefix in place, so the scroll position survives a mid-session burst
 * and the newest entries appear at the top (the most-recent-first order).
 */
export function refreshQuery(state: LibraryBrowseState): LibraryQueryDto {
  const depth = Math.max(LIBRARY_PAGE_SIZE, state.entries.length);
  return { ...browseQuery(state), limit: Math.min(depth, 200) };
}

// ---------------------------------------------------------------------------
// The empty-state split (feedback §3: the empty library ≠ the
// narrowed no-results)
// ---------------------------------------------------------------------------

/** How many filters (and the search) are actively narrowing. */
export function activeFilterCount(state: LibraryBrowseState): number {
  let count = 0;
  if (state.filters.platform !== null) count += 1;
  if (state.filters.authorId !== null) count += 1;
  if (state.filters.mode !== null) count += 1;
  if (state.filters.mediaType !== null) count += 1;
  // The two organize dimensions narrow exactly like the facets do (a
  // tag or group browse with zero matches is the no-results state, not
  // the first-run empty library).
  if (state.filters.tags.length > 0) count += 1;
  if (state.filters.groupId !== null) count += 1;
  if (state.search !== "") count += 1;
  return count;
}

/** The first-run empty library: zero matches with nothing narrowing. */
export function isEmptyLibrary(state: LibraryBrowseState): boolean {
  return state.status === "ready" && state.total === 0 && activeFilterCount(state) === 0;
}

/** The no-results state: zero matches with filters/search active. */
export function isNoResults(state: LibraryBrowseState): boolean {
  return state.status === "ready" && state.total === 0 && activeFilterCount(state) > 0;
}

/**
 * The empty state's paste-button click action (T U.6 / UX-R1-13,
 * feedback §3 — the empty state's button goes straight at the action):
 * with a sample link resolved (the dev fixture lane's once-only IPC
 * answer) it fills the smart bar and focuses it; the default form
 * focuses the smart bar alone. Pure — the unit seam behind the
 * button's onClick (the acceptance scenarios' dispatch assertion);
 * the wiring is H1's live pass.
 */
export function emptyPasteClick(
  sampleUrl: string | null,
  onSmartBarFocus: () => void,
  onSmartBarFill: (url: string) => void,
): void {
  if (sampleUrl !== null) {
    onSmartBarFill(sampleUrl);
  } else {
    onSmartBarFocus();
  }
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/** Resets the result set for a changed query (the skeleton's basis). */
function resetResults(state: LibraryBrowseState): LibraryBrowseState {
  return {
    ...state,
    status: "loading",
    entries: [],
    total: 0,
    nextOffset: 0,
    hasMore: false,
    error: null,
    loadMoreError: null,
  };
}

/** The tag filter's canonical order: trimmed, blanks dropped, sorted —
 * an equal set is an equal filter, whichever order the chips were
 * clicked in (the store deduplicates the same way). */
export function sortedTags(tags: readonly string[]): string[] {
  return [...new Set(tags.map((tag) => tag.trim()).filter((tag) => tag !== ""))].sort();
}

/** Field-by-field filter equality (the no-op change guard). */
function shallowEqualFilters(a: BrowseFilters, b: BrowseFilters): boolean {
  return (
    a.platform === b.platform &&
    a.authorId === b.authorId &&
    a.mode === b.mode &&
    a.mediaType === b.mediaType &&
    a.tagMatch === b.tagMatch &&
    a.groupId === b.groupId &&
    a.tags.length === b.tags.length &&
    a.tags.every((tag, index) => tag === b.tags[index])
  );
}
