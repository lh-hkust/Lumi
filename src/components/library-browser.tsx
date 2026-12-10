import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { LayoutGridIcon, ListIcon, LoaderCircleIcon, ShieldCheckIcon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { AppCombobox } from "@/components/app/app-combobox";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { RestoreDialog } from "@/components/restore-dialog";
import { VerifyDialog } from "@/components/verify-dialog";
import { VirtualScroller } from "@/components/virtual-scroller";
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
  sampleCollectLink,
  typeKey,
  type LibraryEntryDto,
} from "@/lib/library";
import {
  detectRestoreOffer,
  dismissRestoreFork,
  getRedownloadMissing,
  importManifest,
  redownloadMissing,
  registerOrphan,
  setRedownloadMissing,
  verifyLibrary,
} from "@/lib/recovery";
import {
  initialRestoreState,
  initialVerifyState,
  restoreReducer,
  verifyReducer,
} from "@/lib/recovery-state";
import {
  browseQuery,
  browseReducer,
  emptyPasteClick,
  initialBrowseState,
  isEmptyLibrary,
  isNoResults,
  nextPageQuery,
  refreshQuery,
  ENTRY_REFRESH_DEBOUNCE_MS,
  SEARCH_DEBOUNCE_MS,
} from "@/lib/library-browse-state";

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

/** What the empty state's paste button asks of the page that owns the
 * smart bar (T U.6 / UX-R1-13, feedback §3 — the empty state's button
 * goes straight at the action): the journey state (`state.input` /
 * `state.bar`) lives on the library page, so the two direct actions are
 * lifted callbacks, not URL params — same-page navigation would trip
 * the `?focus=bar` mount effect's once-guard, and the sample form
 * needs the reducer's fill anyway. */
export interface LibraryBrowserProps {
  /** The default paste action: focuses the page's smart bar. */
  onSmartBarFocus: () => void;
  /** The sample action (the dev lane's link): fills the smart bar with
   * the URL and focuses it — Enter finishes the J1 journey. */
  onSmartBarFill: (url: string) => void;
}

export function LibraryBrowser({ onSmartBarFocus, onSmartBarFill }: LibraryBrowserProps) {
  const { t } = useTranslation();
  const [state, dispatch] = useReducer(browseReducer, undefined, initialBrowseState);
  // The raw search input — debounced into the reducer's committed
  // keyword (the IPC never sees keystrokes).
  const [searchInput, setSearchInput] = useState("");
  const [loadingMore, setLoadingMore] = useState(false);
  const [columns, setColumns] = useState(5);

  // — the J6 recovery surfaces (T 3.9): the restore flow (welcome fork
  // → import → report) and the verify flow (verify → report → disposal).
  // Pure reducers in `src/lib/recovery-state.ts`; this component owns
  // the IPC wiring and the browse-refresh side effects.
  const [restore, dispatchRestore] = useReducer(restoreReducer, undefined, initialRestoreState);
  const [verify, dispatchVerify] = useReducer(verifyReducer, undefined, initialVerifyState);

  // — the dev fixture lane's sample link (T U.6 / UX-R1-13): resolved
  // once, lazily, exactly when the first-run empty state first shows
  // (that is the empty guidance's own mount moment — it renders only
  // under `isEmptyLibrary`). Error-silent → null: production lanes and
  // plain dev answer null (the command is debug-only IPC), and the
  // empty state keeps its default paste form. The once-ref rather than
  // a dispose guard: Strict Mode's mount→cleanup→remount cycle would
  // discard run 1's answer before it lands (the guard lets the still-
  // mounted component receive the late answer; an unmounted one drops
  // it silently, which is the same no-op).
  const [sampleUrl, setSampleUrl] = useState<string | null>(null);
  const sampleLinkResolved = useRef(false);
  useEffect(() => {
    if (sampleLinkResolved.current || !isEmptyLibrary(state)) return;
    sampleLinkResolved.current = true;
    sampleCollectLink()
      .then((url) => {
        if (url !== null) setSampleUrl(url);
      })
      .catch(() => {
        /* error-silent: the default paste form stays */
      });
    // Fire-once on the first empty state: status/total are the
    // emptiness carriers (the filters stay null in the first-run state
    // this serves); later re-runs are the guard's no-ops.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.status, state.total]);

  // The latest state for the event-driven callbacks (the entry feed,
  // the load-more observer, the retry) — read only inside callbacks.
  const stateRef = useRef(state);
  stateRef.current = state;
  const restoreRef = useRef(restore);
  restoreRef.current = restore;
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
    // Stop re-firing on a persistent failure — the retry button re-arms.
    if (latest.loadMoreError) return;
    const query = nextPageQuery(latest);
    if (!query) return;
    inFlight.current = true;
    setLoadingMore(true);
    const seq = latest.requestSeq;
    queryLibrary(query)
      .then((page) => dispatch({ type: "page-appended", page, seq }))
      .catch((error: { code?: string; message?: string }) => {
        dispatch({
          type: "load-more-failed",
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

  // — the J6 restore detection (T 3.9): the page-level first-launch
  // check — the browse settled on the empty library (status ready,
  // total 0, nothing narrowing) → one `detect_restore_offer` read
  // (manifest probe + empty count — no full-disk scan). The ref guard fires it
  // once per mount; the offer's own once-only shape comes from the
  // persisted fresh-start marker the backend consults.
  const restoreChecked = useRef(false);
  useEffect(() => {
    if (restoreChecked.current) return;
    if (!isEmptyLibrary(state)) return;
    restoreChecked.current = true;
    detectRestoreOffer()
      .then((offer) => {
        if (offer.available) dispatchRestore({ type: "offer-shown", offer });
      })
      .catch(() => {
        /* silent: the empty-state entry stays the fallback path */
      });
    // The empty-library verdict only moves with status/total; the
    // guard makes the rest irrelevant.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.status, state.total]);

  // — the report page's redownload_missing switch: its persisted value
  // loads when the dialog opens (FB-03: the switch renders the stored
  // state, not the default, once the read lands) —
  useEffect(() => {
    if (restore.phase === "hidden" || restore.redownloadLoaded) return;
    let disposed = false;
    getRedownloadMissing().then((value) => {
      if (!disposed) dispatchRestore({ type: "redownload-loaded", value });
    });
    return () => {
      disposed = true;
    };
  }, [restore.phase, restore.redownloadLoaded]);

  // — the restore actions (J6 steps 1–4) —
  const startRestore = useCallback(() => {
    dispatchRestore({ type: "restore-started" });
    importManifest(null)
      .then((report) => dispatchRestore({ type: "import-resolved", report }))
      .catch((error: { code?: string }) =>
        dispatchRestore({ type: "import-failed", code: error.code ?? "disk_error" }),
      );
  }, []);

  const freshStart = useCallback(() => {
    // Fresh start (J6 step 1): persist the dismissal (warn-not-throw) and
    // close — the still-empty library keeps the entry-point button.
    void dismissRestoreFork();
    dispatchRestore({ type: "fresh-started" });
  }, []);

  const toggleRedownload = useCallback((value: boolean) => {
    dispatchRestore({ type: "redownload-toggled", value });
    void setRedownloadMissing(value);
  }, []);

  const refreshAfterRestore = useCallback(() => {
    // J6 step 4: done → the browse re-queries (the empty state clears, the imported
    // entries appear) — the same refresh the entry feed runs.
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
  }, []);

  const closeRestore = useCallback(() => {
    const wasReport = restoreRef.current.phase === "report";
    dispatchRestore({ type: "closed" });
    if (wasReport) refreshAfterRestore();
  }, [refreshAfterRestore]);

  // — the verify actions (FR-LB-08): the toolbar's verify button and the
  // report page's disposal (redownload / register / ignore) —
  const openVerify = useCallback(() => {
    dispatchVerify({ type: "verify-started" });
    verifyLibrary()
      .then((report) => dispatchVerify({ type: "verify-resolved", report }))
      .catch((error: { code?: string }) =>
        dispatchVerify({ type: "verify-failed", code: error.code ?? "disk_error" }),
      );
  }, []);

  const runRedownload = useCallback(() => {
    // Redownload-missing (FR-LB-08-H1): the switch write — the missing works
    // re-collect at the next task execution covering them (the
    // documented mechanism; no download fires from the report page).
    redownloadMissing()
      .then(() => dispatchVerify({ type: "redownload-resolved" }))
      .catch(() => dispatchVerify({ type: "verify-failed", code: "disk_error" }));
  }, []);

  const registerOneOrphan = useCallback((directory: string) => {
    dispatchVerify({ type: "orphan-register-started", directory });
    registerOrphan(directory)
      .then(() => dispatchVerify({ type: "orphan-register-resolved", directory }))
      .catch((error: { code?: string }) =>
        dispatchVerify({
          type: "orphan-register-failed",
          directory,
          code: error.code ?? "disk_error",
        }),
      );
  }, []);

  const registerAllOrphans = useCallback((directories: string[]) => {
    dispatchVerify({ type: "register-all-started" });
    void (async () => {
      for (const directory of directories) {
        dispatchVerify({ type: "orphan-register-started", directory });
        try {
          await registerOrphan(directory);
          dispatchVerify({ type: "orphan-register-resolved", directory });
        } catch (error) {
          dispatchVerify({
            type: "orphan-register-failed",
            directory,
            code: (error as { code?: string }).code ?? "disk_error",
          });
          break; // the first failure stops the batch; the row shows inline
        }
      }
      dispatchVerify({ type: "register-all-resolved" });
    })();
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

  const retryLoadMore = useCallback(() => {
    dispatch({ type: "load-more-retry" });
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
        {/* — the author filter (UX-R1-11, T U.13): the facets set can
            outgrow direct scanning, so the native `AppSelect` upgrades
            to the searchable combobox (the same options data and
            `setFilter` commit, plus type-to-filter and the keyboard
            navigation); the other three filters stay selects (their
            sets stay short). — */}
        <AppCombobox
          data-browse-filter="author"
          options={authorOptions}
          value={state.filters.authorId ?? "all"}
          aria-label={t("library.browse.filter_author")}
          placeholder={t("library.browse.author_search_placeholder")}
          emptyLabel={t("library.browse.author_no_match")}
          onChange={(value) => setFilter("authorId", value)}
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
          data-verify-entry="true"
          variant="ghost"
          size="sm"
          aria-label={t("library.verify.button")}
          onClick={openVerify}
        >
          <ShieldCheckIcon className="size-4" aria-hidden="true" />
          <span className="hidden sm:inline">{t("library.verify.button")}</span>
        </AppButton>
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
      {isEmptyLibrary(state) ? (
        <EmptyLibraryGuidance
          onRestore={startRestore}
          onSmartBarFocus={onSmartBarFocus}
          onSmartBarFill={onSmartBarFill}
          sampleUrl={sampleUrl}
        />
      ) : null}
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
          scrollAttribute="data-browse-scroll"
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
              ) : state.loadMoreError ? (
                <div
                  className="text-destructive flex items-center gap-2 py-2 text-sm"
                  role="alert"
                  data-browse-load-more-error={state.loadMoreError}
                >
                  <span>{t("library.browse.load_failed")}</span>
                  <AppButton variant="outline" size="sm" onClick={retryLoadMore}>
                    {t("library.browse.retry")}
                  </AppButton>
                </div>
              ) : null}
              <div ref={sentinelRef} style={{ height: 1 }} aria-hidden="true" />
            </>
          }
        />
      ) : null}
      {/* — the J6 recovery surfaces (T 3.9): the restore dialog (welcome
          fork / import report) and the verify dialog (verify + disposal) — */}
      <RestoreDialog
        state={restore}
        onRestore={startRestore}
        onFreshStart={freshStart}
        onRedownloadToggle={toggleRedownload}
        onClose={closeRestore}
      />
      <VerifyDialog
        state={verify}
        onVerify={openVerify}
        onRedownload={runRedownload}
        onRegisterOrphan={registerOneOrphan}
        onRegisterAll={registerAllOrphans}
        onClose={() => dispatchVerify({ type: "closed" })}
      />
    </section>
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
 * supported link formats, the J6 restore entry (T 3.9 enabled it:
 * the button starts the import from the library root's manifest —
 * the placeholder's "later version" era ended), and — T U.6
 * (UX-R1-13) — the direct action itself: the paste button that goes
 * straight at the smart bar.
 */
export function EmptyLibraryGuidance({
  onRestore,
  onSmartBarFocus,
  onSmartBarFill,
  sampleUrl,
}: {
  onRestore: () => void;
  onSmartBarFocus: () => void;
  onSmartBarFill: (url: string) => void;
  /** The dev fixture lane's sample link (the browser's once-only
   * resolution); null = the default paste form. */
  sampleUrl: string | null;
}) {
  const { t } = useTranslation();
  return (
    <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
      <p className="text-sm font-medium">{t("library.empty.title")}</p>
      <p className="text-muted-foreground text-sm">{t("library.empty.guidance")}</p>
      <div className="mt-2 flex flex-col gap-1">
        {/* The direct action (the main journey's entry): the default
            form focuses the smart bar; the sample form (the dev lane)
            fills it with the sample link and focuses it (the Enter
            after that finishes the J1 journey offline). Primary weight:
            the first-run CTA; the restore entry below stays the quiet
            outline. */}
        <AppButton
          data-empty-paste-entry="true"
          size="sm"
          onClick={() => emptyPasteClick(sampleUrl, onSmartBarFocus, onSmartBarFill)}
        >
          {sampleUrl !== null ? t("library.empty.try_sample") : t("library.empty.paste_first")}
        </AppButton>
        <AppButton variant="outline" size="sm" onClick={onRestore} data-restore-entry="true">
          {t("library.browse.empty.restore")}
        </AppButton>
        <span className="text-muted-foreground text-xs">
          {t("library.browse.empty.restore_hint")}
        </span>
      </div>
    </div>
  );
}
