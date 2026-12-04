import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { LayoutGridIcon, ListIcon, LoaderCircleIcon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import {
  cachedCover,
  coverFileOf,
  entryDate,
  entryTitle,
  libraryFacets,
  modeKey,
  onLibraryEntryCreated,
  platformKey,
  queryLibrary,
  readLibraryFile,
  rememberCover,
  typeKey,
  type LibraryEntryDto,
} from "@/lib/library";
import {
  browseQuery,
  browseReducer,
  initialBrowseState,
  isEmptyLibrary,
  isNoResults,
  nextPageQuery,
  refreshQuery,
  ENTRY_REFRESH_DEBOUNCE_MS,
  SEARCH_DEBOUNCE_MS,
} from "@/lib/library-browse-state";
import {
  createHeightModel,
  offsetY,
  resizeHeightModel,
  setMeasuredHeight,
  totalHeight,
  visibleWindow,
  type HeightModel,
} from "@/lib/virtual-list";

// The library browse section (T 2.8 / FR-LB-04 + 05): the toolbar
// (search + the four filters + the dual view), the windowed-rendered
// result area, the skeleton, the two empty states, and the
// library_entry_created auto-refresh. The behavior lives in the pure
// reducer (`src/lib/library-browse-state.ts`) and the windowing math
// (`src/lib/virtual-list.ts`) — this component is the wiring: IPC in,
// events out, rows rendered through the App* primitives.
//
// The virtual scroller is the self-built replacement for TanStack
// Virtual (not installable offline): windowed rendering over a measured
// height model — the visible window is the mount set, rows are memoized
// so scrolling updates positions without re-rendering row contents, and
// a measured height adjusts only the offsets after it.

/** The grid card's minimum width (the auto-fill grid's 11rem). */
const CARD_MIN_WIDTH_PX = 176;

/** The grid's gutter (gap-3). */
const GRID_GAP_PX = 12;

/** The row-height estimates until a row is measured. */
const GRID_ROW_ESTIMATE_PX = 264;
const LIST_ROW_ESTIMATE_PX = 68;

/** The overscan rows beyond the viewport (grid / list). */
const GRID_OVERSCAN = 4;
const LIST_OVERSCAN = 8;

/** The skeleton's card count (one viewport of a 960×640 window). */
const SKELETON_CARDS = 12;

export function LibraryBrowser() {
  const { t } = useTranslation();
  const [state, dispatch] = useReducer(browseReducer, undefined, initialBrowseState);
  // The raw search input — debounced into the reducer's committed
  // keyword (the IPC never sees keystrokes).
  const [searchInput, setSearchInput] = useState("");
  const [loadingMore, setLoadingMore] = useState(false);
  const [columns, setColumns] = useState(5);

  // The latest state for the event-driven callbacks (the entry feed,
  // the load-more observer, the retry) — read only inside callbacks.
  const stateRef = useRef(state);
  stateRef.current = state;
  const inFlight = useRef(false);
  const refreshTimer = useRef<number | null>(null);

  // — the committed search: debounced behind the keystrokes —
  useEffect(() => {
    const timer = window.setTimeout(
      () => dispatch({ type: "search-set", search: searchInput }),
      SEARCH_DEBOUNCE_MS,
    );
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  // — the first page: fetched whenever the query generation moves (a
  // filter or the committed search changed). Pagination appends never
  // move `requestSeq`, so they never refetch page 0.
  const firstPageQuery = useMemo(
    () => browseQuery(state),
    // requestSeq changes exactly when the filters/search change (both
    // bump it); depending on `state` would refetch on every append.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [state.requestSeq],
  );
  useEffect(() => {
    let disposed = false;
    const seq = stateRef.current.requestSeq;
    queryLibrary(firstPageQuery)
      .then((page) => {
        if (!disposed) dispatch({ type: "results-loaded", page, seq });
      })
      .catch((error: { code?: string; message?: string }) => {
        if (!disposed) {
          dispatch({
            type: "load-failed",
            message: `${error.code ?? "unknown"}: ${error.message ?? ""}`,
          });
        }
      });
    return () => {
      disposed = true;
    };
  }, [firstPageQuery]);

  // — the filter dropdowns' options (loaded once; refreshed with the
  // entry batches so a new platform/author becomes selectable) —
  useEffect(() => {
    libraryFacets()
      .then((facets) => dispatch({ type: "facets-loaded", facets }))
      .catch(() => {
        /* the dropdowns stay on their static "all" options */
      });
  }, []);

  // — the next page: the sentinel entering the viewport loads more —
  const loadMore = useCallback(() => {
    if (inFlight.current) return;
    const latest = stateRef.current;
    const query = nextPageQuery(latest);
    if (!query) return;
    inFlight.current = true;
    setLoadingMore(true);
    const seq = latest.requestSeq;
    queryLibrary(query)
      .then((page) => dispatch({ type: "page-appended", page, seq }))
      .catch((error: { code?: string; message?: string }) => {
        dispatch({
          type: "load-failed",
          message: `${error.code ?? "unknown"}: ${error.message ?? ""}`,
        });
      })
      .finally(() => {
        inFlight.current = false;
        setLoadingMore(false);
      });
  }, []);

  const sentinelRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (!sentinel) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) loadMore();
      },
      { rootMargin: "400px 0px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [loadMore, state.hasMore, state.nextOffset, state.entries.length]);

  // — the auto-refresh: the library_entry_created feed, debounced into
  // one batched re-query of the loaded prefix (the event-side
  // throttle) — the new cards appear at the top of the
  // most-recent-first order without disturbing
  // the scroll position —
  useEffect(() => {
    const promise = onLibraryEntryCreated(() => {
      dispatch({ type: "entry-created" });
      if (refreshTimer.current !== null) window.clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(() => {
        refreshTimer.current = null;
        const latest = stateRef.current;
        const seq = latest.requestSeq;
        queryLibrary(refreshQuery(latest))
          .then((page) => dispatch({ type: "results-loaded", page, seq }))
          .catch(() => {
            /* silent: the next entry event retries the refresh */
          });
        libraryFacets()
          .then((facets) => dispatch({ type: "facets-loaded", facets }))
          .catch(() => {
            /* the dropdowns keep their current options */
          });
      }, ENTRY_REFRESH_DEBOUNCE_MS);
    });
    return () => {
      if (refreshTimer.current !== null) window.clearTimeout(refreshTimer.current);
      void promise.then((unlisten) => unlisten());
    };
  }, []);

  // — the retry of a failed first page —
  const retry = useCallback(() => {
    const seq = stateRef.current.requestSeq;
    queryLibrary(browseQuery(stateRef.current))
      .then((page) => dispatch({ type: "results-loaded", page, seq }))
      .catch((error: { code?: string; message?: string }) => {
        dispatch({
          type: "load-failed",
          message: `${error.code ?? "unknown"}: ${error.message ?? ""}`,
        });
      });
  }, []);

  // — the toolbar's options —
  const platformOptions = useMemo<AppSelectOption[]>(() => {
    const options: AppSelectOption[] = [{ value: "all", label: t("library.browse.filter_all") }];
    for (const platform of state.facets?.platforms ?? []) {
      const key = platformKey(platform);
      options.push({ value: platform, label: key ? t(key) : platform });
    }
    return options;
  }, [state.facets, t]);
  const authorOptions = useMemo<AppSelectOption[]>(() => {
    const options: AppSelectOption[] = [{ value: "all", label: t("library.browse.filter_all") }];
    for (const author of state.facets?.authors ?? []) {
      options.push({ value: author.author_id, label: author.author_name });
    }
    return options;
  }, [state.facets]);
  const modeOptions = useMemo<AppSelectOption[]>(
    () => [
      { value: "all", label: t("library.browse.filter_all") },
      { value: "post", label: t("library.browse.mode_post") },
      { value: "like", label: t("library.browse.mode_like") },
      { value: "collect", label: t("library.browse.mode_collect") },
    ],
    [t],
  );
  const typeOptions = useMemo<AppSelectOption[]>(
    () => [
      { value: "all", label: t("library.browse.filter_all") },
      { value: "video", label: t("library.type.video") },
      { value: "image_gallery", label: t("library.type.image_gallery") },
      { value: "image", label: t("library.type.image") },
    ],
    [t],
  );

  const setFilter = useCallback(
    (key: "platform" | "authorId" | "mode" | "mediaType", value: string) => {
      dispatch({ type: "filters-set", filters: { [key]: value === "all" ? null : value } });
    },
    [],
  );

  const clearNarrowing = useCallback(() => {
    dispatch({
      type: "filters-set",
      filters: { platform: null, authorId: null, mode: null, mediaType: null },
    });
    setSearchInput("");
  }, []);

  // — the windowed rows (grid rows of N cards, or list rows) —
  const rowCount =
    state.view === "grid" ? Math.ceil(state.entries.length / columns) : state.entries.length;
  const renderRow = useCallback(
    (index: number): ReactNode => {
      if (state.view === "grid") {
        const slice = state.entries.slice(index * columns, (index + 1) * columns);
        return (
          <div
            className="grid gap-3"
            style={{ gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` }}
          >
            {slice.map((entry) => (
              <LibraryCard key={`${entry.platform}/${entry.work_id}`} entry={entry} />
            ))}
          </div>
        );
      }
      const entry = state.entries[index];
      if (!entry) return null;
      return <LibraryRow key={`${entry.platform}/${entry.work_id}`} entry={entry} />;
    },
    [state.view, state.entries, columns],
  );

  const handleViewportWidth = useCallback((width: number) => {
    const next = Math.max(
      1,
      Math.min(8, Math.floor((width + GRID_GAP_PX) / (CARD_MIN_WIDTH_PX + GRID_GAP_PX))),
    );
    setColumns((previous) => (previous === next ? previous : next));
  }, []);

  const showSkeleton = state.status === "loading" && state.entries.length === 0;
  const showError = state.status === "error" && state.entries.length === 0;

  return (
    <section className="flex min-h-0 flex-1 flex-col gap-3" aria-label={t("library.browse.title")}>
      {/* — the toolbar: search + the four filters + the dual view — */}
      <div className="flex flex-wrap items-center gap-2">
        <AppInput
          data-browse-search="true"
          value={searchInput}
          placeholder={t("library.browse.search_placeholder")}
          aria-label={t("library.browse.search_placeholder")}
          onChange={(event) => setSearchInput(event.target.value)}
          className="w-52"
        />
        <AppSelect
          data-browse-filter="platform"
          options={platformOptions}
          value={state.filters.platform ?? "all"}
          aria-label={t("library.browse.filter_platform")}
          onChange={(event) => setFilter("platform", event.target.value)}
          className="w-32"
        />
        <AppSelect
          data-browse-filter="author"
          options={authorOptions}
          value={state.filters.authorId ?? "all"}
          aria-label={t("library.browse.filter_author")}
          onChange={(event) => setFilter("authorId", event.target.value)}
          className="w-36"
        />
        <AppSelect
          data-browse-filter="mode"
          options={modeOptions}
          value={state.filters.mode ?? "all"}
          aria-label={t("library.browse.filter_mode")}
          onChange={(event) => setFilter("mode", event.target.value)}
          className="w-28"
        />
        <AppSelect
          data-browse-filter="type"
          options={typeOptions}
          value={state.filters.mediaType ?? "all"}
          aria-label={t("library.browse.filter_type")}
          onChange={(event) => setFilter("mediaType", event.target.value)}
          className="w-28"
        />
        <span className="flex-1" />
        <AppButton
          data-browse-view="grid"
          variant={state.view === "grid" ? "secondary" : "ghost"}
          size="sm"
          aria-pressed={state.view === "grid"}
          aria-label={t("library.browse.view_grid")}
          onClick={() => dispatch({ type: "view-set", view: "grid" })}
        >
          <LayoutGridIcon className="size-4" aria-hidden="true" />
        </AppButton>
        <AppButton
          data-browse-view="list"
          variant={state.view === "list" ? "secondary" : "ghost"}
          size="sm"
          aria-pressed={state.view === "list"}
          aria-label={t("library.browse.view_list")}
          onClick={() => dispatch({ type: "view-set", view: "list" })}
        >
          <ListIcon className="size-4" aria-hidden="true" />
        </AppButton>
        <span className="text-muted-foreground text-xs whitespace-nowrap" data-browse-count>
          {t("library.browse.count", { total: state.total })}
        </span>
      </div>

      {/* — the states: skeleton / error / empty library / no results — */}
      {showSkeleton ? <BrowseSkeleton /> : null}
      {showError ? (
        <div className="text-destructive flex items-center gap-3 text-sm" role="alert">
          <span>{t("library.browse.load_failed")}</span>
          <AppButton variant="outline" size="sm" onClick={retry}>
            {t("library.browse.retry")}
          </AppButton>
        </div>
      ) : null}
      {isEmptyLibrary(state) ? <EmptyLibraryGuidance /> : null}
      {isNoResults(state) ? (
        <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
          <p className="text-sm font-medium">{t("library.browse.no_results.title")}</p>
          <AppButton variant="outline" size="sm" onClick={clearNarrowing}>
            {t("library.browse.no_results.clear")}
          </AppButton>
        </div>
      ) : null}

      {/* — the windowed result area — */}
      {state.entries.length > 0 ? (
        <VirtualScroller
          resetKey={state.view}
          rowCount={rowCount}
          estimatedRowHeight={state.view === "grid" ? GRID_ROW_ESTIMATE_PX : LIST_ROW_ESTIMATE_PX}
          overscan={state.view === "grid" ? GRID_OVERSCAN : LIST_OVERSCAN}
          renderRow={renderRow}
          onViewportWidth={handleViewportWidth}
          footer={
            <>
              {loadingMore ? (
                <p
                  className="text-muted-foreground flex items-center gap-1.5 py-2 text-sm"
                  role="status"
                >
                  <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
                  {t("library.browse.loading_more")}
                </p>
              ) : null}
              <div ref={sentinelRef} style={{ height: 1 }} aria-hidden="true" />
            </>
          }
        />
      ) : null}
    </section>
  );
}

// ---------------------------------------------------------------------------
// The virtual scroller (windowed rendering, variable row heights)
// ---------------------------------------------------------------------------

/** The scroller's height model plus the row-semantics reset key. */
interface ScrollerModel extends HeightModel {
  /** The `resetKey` the model was built under (the view switch). */
  resetKey: string;
}

/**
 * The windowed list container: a scroll element, a spacer of the modeled
 * total height, and absolutely-positioned rows for the visible window
 * only (`visibleWindow` IS the mount set). Rows are measured through a
 * ResizeObserver — a measured height shifts only the offsets after it.
 * Scroll updates run rAF-throttled and re-render the window wrappers;
 * the row contents themselves are memoized components, so scrolling
 * moves rows without re-rendering them (partial updates: positions
 * move, contents stay memoized).
 */
function VirtualScroller({
  resetKey,
  rowCount,
  estimatedRowHeight,
  overscan,
  renderRow,
  onViewportWidth,
  footer,
}: {
  /** Changing this (the view switch) rebuilds the height model — grid
   * rows and list rows are different row semantics. */
  resetKey: string;
  rowCount: number;
  estimatedRowHeight: number;
  overscan: number;
  renderRow: (index: number) => ReactNode;
  onViewportWidth: (width: number) => void;
  footer: ReactNode;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const modelRef = useRef<ScrollerModel>({
    ...createHeightModel(0, estimatedRowHeight),
    resetKey,
  });
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(0);
  const [revision, setRevision] = useState(0);
  const rafPending = useRef<number | null>(null);

  // Rebuild/resize the model as the rows change. Idempotent per render
  // (the same inputs rebuild the same model), so Strict Mode's double
  // render is safe.
  if (modelRef.current.resetKey !== resetKey || modelRef.current.count !== rowCount) {
    const previous = modelRef.current;
    modelRef.current =
      previous.resetKey !== resetKey || previous.count === 0
        ? { ...createHeightModel(rowCount, estimatedRowHeight), resetKey }
        : { ...resizeHeightModel(previous, rowCount, estimatedRowHeight), resetKey };
  }
  const model = modelRef.current;

  // The container's size: the viewport height for the window, the width
  // for the grid's column count.
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const observer = new ResizeObserver(() => {
      setViewport(container.clientHeight);
      onViewportWidth(container.clientWidth);
    });
    observer.observe(container);
    setViewport(container.clientHeight);
    onViewportWidth(container.clientWidth);
    return () => observer.disconnect();
  }, [onViewportWidth]);

  // The scroll: rAF-throttled — one window update per frame at most.
  const handleScroll = useCallback(() => {
    if (rafPending.current !== null) return;
    rafPending.current = window.requestAnimationFrame(() => {
      rafPending.current = null;
      const container = containerRef.current;
      if (container) setScrollTop(container.scrollTop);
    });
  }, []);
  useEffect(
    () => () => {
      if (rafPending.current !== null) window.cancelAnimationFrame(rafPending.current);
    },
    [],
  );

  // The row measurement: heights flow back into the model; a change
  // shifts only the offsets after the row (the suffix recompute).
  const win = visibleWindow(model, scrollTop, viewport, overscan);
  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const rows = Array.from(container.querySelectorAll<HTMLElement>("[data-vrow]"));
    if (rows.length === 0) return;
    const observer = new ResizeObserver((records) => {
      let changed = false;
      for (const record of records) {
        const element = record.target as HTMLElement;
        const index = Number(element.dataset.vrow);
        if (Number.isInteger(index)) {
          changed = setMeasuredHeight(modelRef.current, index, element.offsetHeight) || changed;
        }
      }
      if (changed) setRevision((value) => value + 1);
    });
    for (const row of rows) observer.observe(row);
    return () => observer.disconnect();
    // Re-observe whenever the window's membership changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [win.start, win.end, rowCount, resetKey, revision]);

  const rows: ReactNode[] = [];
  for (let index = win.start; index < win.end; index += 1) {
    rows.push(
      <div
        key={index}
        data-vrow={index}
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          transform: `translateY(${offsetY(model, index)}px)`,
        }}
      >
        {renderRow(index)}
      </div>,
    );
  }

  return (
    <div
      ref={containerRef}
      onScroll={handleScroll}
      className="relative min-h-0 flex-1 overflow-y-auto"
      data-browse-scroll="true"
    >
      <div style={{ height: totalHeight(model) }} aria-hidden="true" />
      {rows}
      {footer}
    </div>
  );
}

// ---------------------------------------------------------------------------
// The cards and rows (memoized — scroll updates positions, not contents)
// ---------------------------------------------------------------------------

/** One grid card: the thumbnail, the title, the author, the badges. */
const LibraryCard = memo(function LibraryCard({ entry }: { entry: LibraryEntryDto }) {
  const { t } = useTranslation();
  const mode = modeKey(entry.mode);
  return (
    <div className="bg-card text-card-foreground shadow-elevation-1 flex flex-col gap-2 rounded-lg border p-2">
      <LibraryCover entry={entry} aspect="square" />
      <p className="line-clamp-2 text-sm leading-snug font-medium">{entryTitle(entry)}</p>
      <div className="flex items-center justify-between gap-1">
        <span className="text-muted-foreground truncate text-xs">{entry.author_name}</span>
        <AppBadge>{t(typeKey(entry.media_type))}</AppBadge>
      </div>
      <div className="flex items-center justify-between gap-1">
        <span className="text-muted-foreground text-xs">{entryDate(entry)}</span>
        {mode ? <AppBadge tone="muted">{t(mode)}</AppBadge> : null}
      </div>
    </div>
  );
});

/** One list row: the thumbnail, the title, the author, the badges, the date. */
const LibraryRow = memo(function LibraryRow({ entry }: { entry: LibraryEntryDto }) {
  const { t } = useTranslation();
  const mode = modeKey(entry.mode);
  const platform = platformKey(entry.platform);
  return (
    <div className="bg-card text-card-foreground flex items-center gap-3 rounded-lg border p-2">
      <LibraryCover entry={entry} aspect="thumb" />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <p className="truncate text-sm font-medium">{entryTitle(entry)}</p>
        <div className="text-muted-foreground flex items-center gap-2 text-xs">
          <span className="truncate">{entry.author_name}</span>
          <span className="truncate">{platform ? t(platform) : entry.platform}</span>
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-1">
        <AppBadge>{t(typeKey(entry.media_type))}</AppBadge>
        {mode ? <AppBadge tone="muted">{t(mode)}</AppBadge> : null}
        <span className="text-muted-foreground text-xs">{entryDate(entry)}</span>
      </div>
    </div>
  );
});

/** The card/row thumbnail: the cover file fetched once and cached. */
function LibraryCover({ entry, aspect }: { entry: LibraryEntryDto; aspect: "square" | "thumb" }) {
  const path = coverFileOf(entry);
  const [source, setSource] = useState<string | null>(() => (path ? cachedCover(path) : null));
  useEffect(() => {
    if (!path) return;
    const cached = cachedCover(path);
    if (cached) {
      setSource(cached);
      return;
    }
    let disposed = false;
    readLibraryFile(path)
      .then((file) => {
        if (disposed) return;
        const url = `data:${file.mime};base64,${file.data}`;
        rememberCover(path, url);
        setSource(url);
      })
      .catch(() => {
        /* the placeholder stays — a missing cover is not an error */
      });
    return () => {
      disposed = true;
    };
  }, [path]);
  const shape =
    aspect === "square" ? "aspect-square w-full rounded-md" : "size-14 shrink-0 rounded-md";
  if (!source) {
    return <div className={`bg-secondary ${shape}`} aria-hidden="true" />;
  }
  return (
    <img src={source} alt="" loading="lazy" className={`bg-secondary object-cover ${shape}`} />
  );
}

// ---------------------------------------------------------------------------
// The skeleton and the empty states
// ---------------------------------------------------------------------------

/** The first-screen skeleton (FB-02): pulse cards, replaced in place. */
function BrowseSkeleton() {
  const { t } = useTranslation();
  return (
    <div
      className="grid grid-cols-[repeat(auto-fill,minmax(11rem,1fr))] gap-3"
      role="status"
      aria-label={t("library.browse.skeleton_label")}
    >
      {Array.from({ length: SKELETON_CARDS }, (_, index) => (
        <div
          key={index}
          className="bg-card flex flex-col gap-2 rounded-lg border p-2"
          aria-hidden="true"
        >
          <div className="bg-secondary animate-pulse aspect-square w-full rounded-md" />
          <div className="bg-secondary animate-pulse h-4 w-4/5 rounded" />
          <div className="bg-secondary animate-pulse h-3 w-2/5 rounded" />
        </div>
      ))}
    </div>
  );
}

/**
 * The first-run empty library (feedback §3): one guidance line, the
 * supported link formats, and the J6 restore-import entry as a
 * placeholder (Phase 3 enables it — the button is disabled, the hint
 * says when it arrives).
 */
function EmptyLibraryGuidance() {
  const { t } = useTranslation();
  return (
    <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
      <p className="text-sm font-medium">{t("library.empty.title")}</p>
      <p className="text-muted-foreground text-sm">{t("library.empty.guidance")}</p>
      <div className="mt-2 flex flex-col gap-1">
        <AppButton variant="outline" size="sm" disabled>
          {t("library.browse.empty.restore")}
        </AppButton>
        <span className="text-muted-foreground text-xs">
          {t("library.browse.empty.restore_hint")}
        </span>
      </div>
    </div>
  );
}
