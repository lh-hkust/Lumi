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
import {
  CheckIcon,
  FilterXIcon,
  FolderPlusIcon,
  ImageIcon,
  ImagesIcon,
  LayoutGridIcon,
  ListChecksIcon,
  ListIcon,
  LoaderCircleIcon,
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  SearchXIcon,
  ShieldCheckIcon,
  TagsIcon,
  TriangleAlertIcon,
  VideoIcon,
  type LucideIcon,
} from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { AppCombobox } from "@/components/app/app-combobox";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { BrandLogo } from "@/components/app/brand-logo";
import {
  effectiveCardMinPx,
  gridColumnsOf,
  layoutLengthPx,
} from "@/components/app/browse-layout";
import {
  LONG_PRESS_MS,
  cardActionLayerMount,
  nextPressPhase,
  pressEngaged,
  type PressPhase,
} from "@/components/app/long-press";
import { MOBILE_MEDIA_QUERY } from "@/layouts/viewport-tiers";
import { cachedTone, rememberTone, sampleCoverTone } from "@/components/app/cover-tone";
import {
  flattenTimelineRows,
  groupEntriesByCollectedDate,
  type TimelineGroup,
} from "@/components/app/timeline-groups";
import { LibraryCleanupDialog } from "@/components/library-cleanup-dialog";
import { LibraryGroupSidebar } from "@/components/library-group-sidebar";
import { LibraryDetailPanel } from "@/components/library-detail-panel";
import { LibraryOrganizeBar } from "@/components/library-organize-bar";
import {
  OrganizeGroupDialog,
  OrganizeManageTagsDialog,
  OrganizeTagDialog,
} from "@/components/library-organize-dialogs";
import { OrganizeDeleteDialog, OrganizeNameDialog } from "@/components/library-organize-prompts";
import { LibraryTagFilter } from "@/components/library-tag-filter";
import { RestoreDialog } from "@/components/restore-dialog";
import { cleanupErrorCode, deleteLibraryOrphan, removeLibraryEntries } from "@/lib/library-cleanup";
import { VerifyDialog } from "@/components/verify-dialog";
import { VirtualScroller, type ScrollAnchor } from "@/components/virtual-scroller";
import { revealPath } from "@/lib/acquisition";
import {
  cachedCover,
  coverFileOf,
  entryDate,
  entryTitle,
  libraryEntryDetail,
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
import { detailReducer, initialDetailState } from "@/lib/library-detail-state";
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
  ENTRY_REFRESH_MAX_WAIT_MS,
  SEARCH_DEBOUNCE_MS,
} from "@/lib/library-browse-state";
import {
  addLibraryEntriesToGroup,
  createLibraryGroup,
  deleteLibraryGroup,
  deleteLibraryTag,
  describeLibraryEntries,
  listLibraryGroups,
  listLibraryTags,
  organizeErrorCode,
  queryLibraryKeys,
  removeLibraryEntriesFromGroup,
  renameLibraryGroup,
  renameLibraryTag,
  tagLibraryEntries,
  untagLibraryEntries,
  type LibraryEntryKey,
  type LibraryGroupDto,
  type LibraryTagDto,
} from "@/lib/library-organize";
import {
  cleanupReducer,
  initialCleanupState,
  orphanNotice,
  removalNotice,
  type CleanupNotice,
} from "@/lib/library-cleanup-state";
import {
  initialOrganizeState,
  keyId,
  keyOf,
  organizeReducer,
  selectionMembership,
  type MembershipState,
  type SelectionMembership,
} from "@/lib/library-organize-state";
import { cn } from "@/lib/utils";
import { getLibraryDirectory } from "@/settings";
import { useTheme } from "@/theme-provider";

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

/** The pre-measurement fallback metrics (warm's authored 11rem / 0.75rem
 * at the 16px root): the live values come from the theme's layout tokens
 * (--card-min / --grid-gap) once the document can be measured (A2). */
const FALLBACK_CARD_MIN_PX = 176;
const FALLBACK_GRID_GAP_PX = 12;
/** The pre-measurement narrow floor (warm's authored 9rem at 16px). */
const FALLBACK_CARD_MIN_NARROW_PX = 144;

/** The row-height estimates until a row is measured. */
const GRID_ROW_ESTIMATE_PX = 264;
const LIST_ROW_ESTIMATE_PX = 68;
const TIMELINE_ROW_ESTIMATE_PX = 88;

/** The overscan rows beyond the viewport (grid / list). */
const GRID_OVERSCAN = 4;
const LIST_OVERSCAN = 8;

/** The scroll-suspend clear delay (design-language §4.2, immich idea). */
const SCROLL_SUSPEND_CLEAR_MS = 150;

/** The skeleton's card count (one viewport of a 960×640 window). */
const SKELETON_CARDS = 12;

/** One organize mutation: the IPC call(s) `runOrganize` awaits. */
type OrganizeJob = () => Promise<unknown>; // i18n-check-disable-line

/** The height the scroller's spacer reserves under the floating organize
 * bar while the multi-select mode is on. */
const ORGANIZE_BAR_SPACE_PX = 56;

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

  // — the theme's layout face (M6 T6.5 A2): stream is the timeline form
  // (the ~600px column grouped by collection date); warm/night keep the
  // dual view, with the grid's column count driven by the theme tokens. —
  const { resolvedPreset } = useTheme();
  const timeline = resolvedPreset === "stream";
  const metricsRef = useRef({
    cardMinPx: FALLBACK_CARD_MIN_PX,
    narrowPx: FALLBACK_CARD_MIN_NARROW_PX,
    gapPx: FALLBACK_GRID_GAP_PX,
  });
  const lastWidthRef = useRef(0);

  // — the scroll-suspend (A4, optional immich idea): while the browse
  // scroller moves, card transitions are suspended via the data-scrolling
  // attribute; it clears a beat after the last scroll event. —
  const hasRows = state.entries.length > 0;
  useEffect(() => {
    const scroller = document.querySelector<HTMLElement>("[data-browse-scroll]");
    if (!scroller) return;
    let timer: number | null = null;
    const onScroll = () => {
      scroller.dataset.scrolling = "true";
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        delete scroller.dataset.scrolling;
      }, SCROLL_SUSPEND_CLEAR_MS);
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      if (timer !== null) window.clearTimeout(timer);
      delete scroller.dataset.scrolling;
    };
  }, [hasRows, timeline]);

  // — the J6 recovery surfaces (T 3.9): the restore flow (welcome fork
  // → import → report) and the verify flow (verify → report → disposal).
  // Pure reducers in `src/lib/recovery-state.ts`; this component owns
  // the IPC wiring and the browse-refresh side effects.
  const [restore, dispatchRestore] = useReducer(restoreReducer, undefined, initialRestoreState);
  const [verify, dispatchVerify] = useReducer(verifyReducer, undefined, initialVerifyState);

  // — the organize pane (T U.17a / FR-LB-10 + FR-LB-11): the tag and
  // group listings, the group sidebar's visibility, the organize state
  // machine (the multi-select, the dialogs, the mutation faces), and the
  // membership description a membership dialog shows. The behavior lives
  // in the pure reducer (`src/lib/library-organize-state.ts`); this
  // component is the wiring: IPC in, events out.
  const [tags, setTags] = useState<LibraryTagDto[]>([]);
  const [groups, setGroups] = useState<LibraryGroupDto[]>([]);
  // "auto": the sidebar shows once the library has entries (organizing an
  // empty library has nothing to act on); a user toggle is explicit.
  const [groupsPane, setGroupsPane] = useState<"auto" | "open" | "closed">("auto");
  const [organize, dispatchOrganize] = useReducer(organizeReducer, undefined, initialOrganizeState);
  const [membership, setMembership] = useState<SelectionMembership | null>(null);
  // The cleanup pane (T 4.8 / FR-LB-09): the IA-05 confirmation that
  // precedes a removal or an orphan deletion, and the notice a completed
  // one leaves. The behavior lives in the pure reducer
  // (src/lib/library-cleanup-state.ts).
  const [cleanup, dispatchCleanup] = useReducer(cleanupReducer, undefined, initialCleanupState);
  // Stream's form is the full ~600px timeline column (themes.md §1): the
  // groups pane stays closed by default there — the explicit toggle can
  // still open it, narrowing the column as the user's own choice.
  // The phone tier joins that rule (T 6.1, multiplatform.md §3's
  // full-width single column): a 160px pane beside a 375px grid crowds
  // browse the tier promises, so "auto" keeps it closed; the explicit
  // toggle still opens it — the user's own choice, same as stream's.
  const [phoneTier, setPhoneTier] = useState(false);
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const media = window.matchMedia(MOBILE_MEDIA_QUERY);
    const onChange = () => setPhoneTier(media.matches);
    onChange();
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);
  const sidebarVisible =
    groupsPane === "open" ||
    (groupsPane === "auto" && !timeline && !phoneTier && !isEmptyLibrary(state));

  // Read the live layout tokens whenever the preset, the groups pane,
  // or the phone tier moves (a custom theme's density override lands on
  // the next resize; the tokens are inline variables the engine
  // re-applies; the phone tier carries its own card floor — the CSS
  // override above — so crossing 599px re-reads the set).
  useEffect(() => {
    const styles = getComputedStyle(document.documentElement);
    const rootFontPx = Number.parseFloat(styles.fontSize) || 16;
    const cardMin = layoutLengthPx(
      styles.getPropertyValue("--card-min"),
      rootFontPx,
      lastWidthRef.current,
    );
    const narrow = layoutLengthPx(
      styles.getPropertyValue("--card-min-narrow"),
      rootFontPx,
      lastWidthRef.current,
    );
    const gap = layoutLengthPx(
      styles.getPropertyValue("--grid-gap"),
      rootFontPx,
      lastWidthRef.current,
    );
    metricsRef.current = {
      cardMinPx: cardMin ?? FALLBACK_CARD_MIN_PX,
      narrowPx: narrow ?? FALLBACK_CARD_MIN_NARROW_PX,
      gapPx: gap ?? FALLBACK_GRID_GAP_PX,
    };
    if (lastWidthRef.current > 0) {
      setColumns(
        gridColumnsOf(
          lastWidthRef.current,
          effectiveCardMinPx(
            metricsRef.current.cardMinPx,
            metricsRef.current.narrowPx,
            sidebarVisible,
          ),
          metricsRef.current.gapPx,
        ),
      );
    }
  }, [resolvedPreset, sidebarVisible, phoneTier]);
  const selectedIds = useMemo(() => new Set(organize.selected.map(keyId)), [organize.selected]);

  const loadOrganizeLists = useCallback(async () => {
    const [nextTags, nextGroups] = await Promise.all([listLibraryTags(), listLibraryGroups()]);
    setTags(nextTags);
    setGroups(nextGroups);
  }, []);

  // The listings load once and again after every entry refresh or
  // organize mutation, so the chips' and rows' counts stay honest.
  useEffect(() => {
    void loadOrganizeLists();
  }, [loadOrganizeLists]);

  // A changed query clears the selection: entries filtered out of the
  // grid must not stay in a selection the user can no longer see.
  const selectionSeq = useRef(state.requestSeq);
  useEffect(() => {
    if (selectionSeq.current === state.requestSeq) return;
    selectionSeq.current = state.requestSeq;
    dispatchOrganize({ type: "selection-cleared" });
  }, [state.requestSeq]);

  // A membership dialog's description: the selection's tags and groups
  // straight from the engine (entries the grid never loaded included).
  const shownDialog = organize.dialog;
  const dialogKey =
    shownDialog === null
      ? null
      : [shownDialog.type, "id" in shownDialog ? shownDialog.id : ""].join(":");
  useEffect(() => {
    if (shownDialog?.type !== "tag" && shownDialog?.type !== "group") {
      setMembership(null);
      return;
    }
    let disposed = false;
    describeLibraryEntries(organize.selected)
      .then((described) => {
        if (!disposed) setMembership(selectionMembership(described));
      })
      .catch(() => {
        /* the chips stay unpressed; the engine still refuses a stale apply */
      });
    return () => {
      disposed = true;
    };
    // The dialog identity and the selection are the inputs; both change
    // identity exactly when they change.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dialogKey, organize.selected, organize.revision]);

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
  const refreshMaxWaitTimer = useRef<number | null>(null);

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
  const scrollAnchorRef = useRef<ScrollAnchor | null>(null);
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

  // — the auto-refresh: debounced with a max-wait cap (TODO-B2-03 item 1)
  // and scroll preservation (TODO-B2-03 item 2) —
  useEffect(() => {
    const runRefresh = () => {
      if (refreshTimer.current !== null) {
        window.clearTimeout(refreshTimer.current);
        refreshTimer.current = null;
      }
      if (refreshMaxWaitTimer.current !== null) {
        window.clearTimeout(refreshMaxWaitTimer.current);
        refreshMaxWaitTimer.current = null;
      }
      const latest = stateRef.current;
      const seq = latest.requestSeq;
      // Capture the scroll anchor (TODO-B2-03 item 2).
      const scrollContainer = document.querySelector<HTMLElement>("[data-browse-scroll]");
      let anchorEntryKey: string | null = null;
      if (scrollContainer && scrollAnchorRef.current && latest.entries.length > 0) {
        const scrollFraction =
          scrollContainer.scrollHeight > scrollContainer.clientHeight
            ? scrollContainer.scrollTop / (scrollContainer.scrollHeight - scrollContainer.clientHeight)
            : 0;
        const anchorEntryIndex = Math.min(
          Math.max(0, Math.floor(scrollFraction * latest.entries.length)),
          latest.entries.length - 1, // i18n-check-disable-line
        );
        anchorEntryKey = keyId(keyOf(latest.entries[anchorEntryIndex]));
        scrollAnchorRef.current.captureAnchor(anchorEntryIndex);
      }
      queryLibrary(refreshQuery(latest))
        .then((page) => {
          dispatch({ type: "results-loaded", page, seq });
          // Restore the scroll anchor (TODO-B2-03 item 2).
          if (anchorEntryKey && scrollAnchorRef.current) {
            const newIndex = page.entries.findIndex(
              (e) => keyId(keyOf(e)) === anchorEntryKey,
            );
            if (newIndex >= 0) {
              window.requestAnimationFrame(() => {
                scrollAnchorRef.current?.restoreAnchor(newIndex);
              });
            }
          }
        })
        .catch(() => {
          /* silent: the next entry event retries the refresh */
        });
      libraryFacets()
        .then((facets) => dispatch({ type: "facets-loaded", facets }))
        .catch(() => {
          /* the dropdowns keep their current options */
        });
      void loadOrganizeLists();
    };
    const promise = onLibraryEntryCreated(() => {
      dispatch({ type: "entry-created" });
      if (refreshTimer.current !== null) window.clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(runRefresh, ENTRY_REFRESH_DEBOUNCE_MS);
      if (refreshMaxWaitTimer.current === null) {
        refreshMaxWaitTimer.current = window.setTimeout(runRefresh, ENTRY_REFRESH_MAX_WAIT_MS);
      }
    });
    return () => {
      if (refreshTimer.current !== null) window.clearTimeout(refreshTimer.current);
      if (refreshMaxWaitTimer.current !== null) window.clearTimeout(refreshMaxWaitTimer.current);
      void promise.then((unlisten) => unlisten());
    };
  }, [loadOrganizeLists]);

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
    void loadOrganizeLists();
  }, [loadOrganizeLists]);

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

  // — the cleanup actions (T 4.8 / FR-LB-09). The organize bar's Remove
  // opens the IA-05 confirmation for the current selection; the verify
  // report's remove-missing and orphan Delete open it for their own
  // targets. The confirm is the only path to the cleanup commands; a
  // refusal keeps the dialog open with its copy, a success closes it,
  // leaves the notice, and refreshes the loaded rows and the two
  // listings — plus a fresh reconcile when the cleanup came from the
  // verify report, whose marks must not survive the cleanup.
  const requestRemoveSelection = useCallback(() => {
    dispatchCleanup({
      type: "entries-remove-requested",
      keys: organize.selected,
      source: "selection",
    });
  }, [organize.selected]);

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
      filters: {
        platform: null,
        authorId: null,
        mode: null,
        mediaType: null,
        tags: [],
        groupId: null,
      },
    });
    setSearchInput("");
  }, []);

  // A tag chip toggles its tag into (or out of) the tag filter.
  const toggleTagFilter = useCallback((name: string) => {
    const current = stateRef.current.filters.tags;
    dispatch({
      type: "filters-set",
      filters: {
        tags: current.includes(name) ? current.filter((tag) => tag !== name) : [...current, name],
      },
    });
  }, []);

  // — the organize actions (J8 steps 3–5). Every mutation runs through
  // `runOrganize`: busy on, the engine's verdict off (a refusal keeps the
  // dialog open with its copy; a success closes it), then a refresh of
  // the loaded rows and the two listings — the new tags / memberships
  // appear on the cards and in the counts without a manual reload.
  const refreshAfterOrganize = useCallback(async () => {
    const latest = stateRef.current;
    const seq = latest.requestSeq;
    try {
      const page = await queryLibrary(refreshQuery(latest));
      dispatch({ type: "results-loaded", page, seq });
    } catch {
      /* silent: the next entry event or filter change refreshes */
    }
    await loadOrganizeLists();
  }, [loadOrganizeLists]);

  const runOrganize = useCallback(
    async (job: OrganizeJob) => {
      dispatchOrganize({ type: "mutation-started" });
      try {
        await job();
        dispatchOrganize({ type: "mutation-succeeded" });
        await refreshAfterOrganize();
      } catch (error) {
        dispatchOrganize({ type: "mutation-failed", code: organizeErrorCode(error) });
      }
    },
    [refreshAfterOrganize],
  );

  const closeOrganizeDialog = useCallback(() => dispatchOrganize({ type: "dialog-closed" }), []);

  // — the detail panel (T U.17b / FR-LB-12, J8 step 2b): the card the
  // user opened, as the side sheet. The behavior lives in the pure
  // reducer (`src/lib/library-detail-state.ts`); this is the wiring.
  // Opening carries the card's own entry, so the panel renders at once;
  // the one on-demand read adds the file presence when it lands
  // (FR-LB-12-N1: one entry is read, never the library).
  const [detail, dispatchDetail] = useReducer(detailReducer, undefined, initialDetailState);
  const [libraryRoot, setLibraryRoot] = useState<string | null>(null);

  useEffect(() => {
    if (detail.status !== "checking" || detail.key === null) return;
    let disposed = false;
    const seq = detail.requestSeq;
    libraryEntryDetail(detail.key)
      .then((answer) => {
        if (!disposed) {
          dispatchDetail({ type: "resolved", detail: answer, seq, at: performance.now() });
        }
      })
      .catch((error: { code?: string }) => {
        if (disposed) return;
        if (error.code === "entry_not_found") dispatchDetail({ type: "not-found", seq });
        else dispatchDetail({ type: "failed", code: error.code ?? "disk_error", seq });
      });
    return () => {
      disposed = true;
    };
  }, [detail.status, detail.key, detail.requestSeq]);

  // The library root for the panel's absolute file location: read once,
  // the first time a panel opens, best-effort (the root-relative path
  // shows when it cannot be read).
  const rootRequested = useRef(false);
  useEffect(() => {
    if (rootRequested.current || detail.status === "closed") return;
    rootRequested.current = true;
    getLibraryDirectory()
      .then((root) => setLibraryRoot(root))
      .catch(() => {
        /* the root-relative location stays */
      });
  }, [detail.status]);

  // Opening a card: the stable per-card callback (the cards are memoized
  // rows — it takes the entry, never a closure over one).
  const openDetail = useCallback((entry: LibraryEntryDto) => {
    dispatchDetail({
      type: "opened",
      key: keyOf(entry),
      entry,
      at: performance.now(),
    });
  }, []);

  // Closing after "no longer in the library": the rows re-query, so the
  // card that left the library behind the UI disappears.
  const closeDetail = useCallback(() => {
    if (detail.status === "not-found") void refreshAfterOrganize();
    dispatchDetail({ type: "closed" });
  }, [detail.status, refreshAfterOrganize]);

  // The panel's open-folder action: the existing reveal command. A
  // refusal (the directory moved or deleted) rejects, and the panel
  // shows its own notice.
  const openWorkFolder = useCallback((directory: string) => revealPath(directory), []);

  const confirmCleanup = useCallback(async () => {
    const dialog = cleanup.dialog;
    if (dialog === null || cleanup.busy) return;
    dispatchCleanup({ type: "confirm-started" });
    try {
      let notice: CleanupNotice;
      if (dialog.type === "entries") {
        const outcome = await removeLibraryEntries(dialog.keys, dialog.deleteFiles);
        notice = removalNotice(outcome, dialog.keys.length);
      } else {
        const outcome = await deleteLibraryOrphan(dialog.directory);
        notice = orphanNotice(outcome, dialog.directory);
      }
      dispatchCleanup({ type: "confirm-succeeded", notice });
      // The removed works leave the selection with the library.
      if (dialog.type === "entries" && dialog.source === "selection") {
        dispatchOrganize({ type: "selection-cleared" });
      }
      await refreshAfterOrganize();
      const fromVerify = dialog.type === "orphan" || dialog.source === "missing";
      if (fromVerify) openVerify();
    } catch (error) {
      dispatchCleanup({ type: "confirm-failed", code: cleanupErrorCode(error) });
    }
  }, [cleanup.dialog, cleanup.busy, refreshAfterOrganize, openVerify]);

  // The stable per-card callbacks (the cards are memoized rows).
  const toggleEntry = useCallback(
    (key: LibraryEntryKey) => dispatchOrganize({ type: "entry-toggled", key }),
    [],
  );
  const tagOne = useCallback(
    (key: LibraryEntryKey) =>
      dispatchOrganize({ type: "dialog-opened", dialog: { type: "tag" }, keys: [key] }),
    [],
  );
  const groupOne = useCallback(
    (key: LibraryEntryKey) =>
      dispatchOrganize({ type: "dialog-opened", dialog: { type: "group" }, keys: [key] }),
    [],
  );

  // "Select every match": the keys of the grid's own query, loaded
  // pages or not (FR-LB-11's batch-by-tag / batch-by-author route —
  // narrow with the filters, then select all).
  const selectAllMatches = useCallback(async () => {
    try {
      const keys = await queryLibraryKeys(browseQuery(stateRef.current));
      dispatchOrganize({ type: "selection-replaced", keys });
    } catch {
      /* the selection stays as it is */
    }
  }, []);

  // The dialog actions. They read the current organize state directly —
  // they go to dialogs and the bar, never to memoized rows.
  const toggleTag = (tag: LibraryTagDto) =>
    runOrganize(() =>
      membership?.tags.get(tag.name) === "all"
        ? untagLibraryEntries(tag.id, organize.selected)
        : tagLibraryEntries(tag.name, organize.selected),
    );
  const submitNewTag = () =>
    runOrganize(() => tagLibraryEntries(organize.newDraft, organize.selected));
  const toggleGroup = (group: LibraryGroupDto) =>
    runOrganize(() =>
      membership?.groups.get(group.id) === "all"
        ? removeLibraryEntriesFromGroup(group.id, organize.selected)
        : addLibraryEntriesToGroup(group.id, organize.selected),
    );
  const submitNewGroup = () =>
    runOrganize(async () => {
      const created = await createLibraryGroup(organize.newDraft);
      await addLibraryEntriesToGroup(created.id, organize.selected);
    });
  const submitName = () =>
    runOrganize(async () => {
      const dialog = organize.dialog;
      if (dialog?.type === "rename") {
        if (dialog.kind === "tag") {
          // The active tag filter follows the tag to its new name (J8
          // step 5: the browse keeps its filter context).
          const renamed = await renameLibraryTag(dialog.id, organize.draft);
          dispatch({ type: "tag-renamed", from: dialog.name, to: renamed.name });
        } else {
          await renameLibraryGroup(dialog.id, organize.draft);
        }
      } else if (dialog?.type === "create-group") {
        await createLibraryGroup(organize.draft);
      }
    });
  const confirmDelete = () =>
    runOrganize(async () => {
      const dialog = organize.dialog;
      if (dialog?.type !== "delete") return;
      if (dialog.kind === "tag") {
        await deleteLibraryTag(dialog.id);
        dispatch({ type: "tag-forgotten", name: dialog.name });
      } else {
        await deleteLibraryGroup(dialog.id);
        dispatch({ type: "group-forgotten", id: dialog.id });
      }
    });
  const tagMembershipOf = (name: string): MembershipState => membership?.tags.get(name) ?? "none";
  const groupMembershipOf = (id: number): MembershipState => membership?.groups.get(id) ?? "none";

  // — the windowed rows (grid rows of N cards, or list rows). The cards
  // are memoized, so they re-render only when one of their own props
  // changes: the mode, their selection state, or (never) a callback. —
  // The stream timeline flattens date groups into header + entry rows
  // (the same VirtualScroller windowing, A2).
  const timelineGroups = useMemo(
    () => (timeline ? groupEntriesByCollectedDate(state.entries, Date.now()) : []),
    [timeline, state.entries],
  );
  const timelineRows = useMemo(() => flattenTimelineRows(timelineGroups), [timelineGroups]);
  const rowCount = timeline
    ? timelineRows.length
    : state.view === "grid"
      ? Math.ceil(state.entries.length / columns)
      : state.entries.length;
  const renderRow = useCallback(
    (index: number): ReactNode => {
      if (timeline) {
        const row = timelineRows[index];
        if (!row) return null;
        if (row.kind === "header") return <TimelineHeader group={row.group} />;
        const entry = row.entry;
        return (
          <LibraryRow
            key={`${entry.platform}/${entry.work_id}`}
            entry={entry}
            selecting={organize.selecting}
            selected={selectedIds.has(keyId(keyOf(entry)))}
            onToggle={toggleEntry}
            onTag={tagOne}
            onGroup={groupOne}
            onOpen={openDetail}
          />
        );
      }
      if (state.view === "grid") {
        const slice = state.entries.slice(index * columns, (index + 1) * columns);
        return (
          <div
            className="grid gap-grid-gap"
            style={{ gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` }}
          >
            {slice.map((entry) => (
              <LibraryCard
                key={`${entry.platform}/${entry.work_id}`}
                entry={entry}
                selecting={organize.selecting}
                selected={selectedIds.has(keyId(keyOf(entry)))}
                onToggle={toggleEntry}
                onTag={tagOne}
                onGroup={groupOne}
                onOpen={openDetail}
              />
            ))}
          </div>
        );
      }
      const entry = state.entries[index];
      if (!entry) return null;
      return (
        <LibraryRow
          key={`${entry.platform}/${entry.work_id}`}
          entry={entry}
          selecting={organize.selecting}
          selected={selectedIds.has(keyId(keyOf(entry)))}
          onToggle={toggleEntry}
          onTag={tagOne}
          onGroup={groupOne}
          onOpen={openDetail}
        />
      );
    },
    [
      timeline,
      timelineRows,
      state.view,
      state.entries,
      columns,
      organize.selecting,
      selectedIds,
      toggleEntry,
      tagOne,
      groupOne,
      openDetail,
    ],
  );

  const handleViewportWidth = useCallback(
    (width: number) => {
      lastWidthRef.current = width;
      const { cardMinPx, narrowPx, gapPx } = metricsRef.current;
      const next = gridColumnsOf(
        width,
        effectiveCardMinPx(cardMinPx, narrowPx, sidebarVisible),
        gapPx,
      );
      setColumns((previous) => (previous === next ? previous : next));
    },
    [sidebarVisible],
  );

  const retryLoadMore = useCallback(() => {
    dispatch({ type: "load-more-retry" });
  }, []);

  const showSkeleton = state.status === "loading" && state.entries.length === 0;
  const showError = state.status === "error" && state.entries.length === 0;
  // The hostile-state notice (A3): loaded entries whose cover file was
  // never collected — the text and source are safe, browsing continues.
  const missingCovers = useMemo(
    () => state.entries.filter((entry) => coverFileOf(entry) === null).length,
    [state.entries],
  );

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
        {/* The dual view belongs to warm/night; stream's form is the
            timeline itself (themes.md §1), so the toggle steps aside. */}
        {timeline ? null : (
          <>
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
          </>
        )}
        {/* — T U.17a: the multi-select organize mode (J8 step 3) and the
            groups sidebar's visibility. Both are toggles: the pressed
            state names the current mode, the label the action. — */}
        <AppButton
          data-organize-mode="true"
          variant={organize.selecting ? "secondary" : "ghost"}
          size="sm"
          aria-pressed={organize.selecting}
          aria-label={
            organize.selecting ? t("library.organize.mode_exit") : t("library.organize.mode")
          }
          onClick={() => dispatchOrganize({ type: "mode-toggled" })}
        >
          <ListChecksIcon className="size-4" aria-hidden="true" />
          <span className="hidden sm:inline">
            {organize.selecting ? t("library.organize.mode_exit") : t("library.organize.mode")}
          </span>
        </AppButton>
        <AppButton
          data-groups-toggle="true"
          variant={sidebarVisible ? "secondary" : "ghost"}
          size="sm"
          aria-pressed={sidebarVisible}
          aria-label={t("library.organize.groups_toggle")}
          title={t("library.organize.groups_toggle")}
          onClick={() => setGroupsPane(sidebarVisible ? "closed" : "open")}
        >
          {sidebarVisible ? (
            <PanelLeftCloseIcon className="size-4" aria-hidden="true" />
          ) : (
            <PanelLeftOpenIcon className="size-4" aria-hidden="true" />
          )}
        </AppButton>
        <span className="text-muted-foreground text-xs whitespace-nowrap" data-browse-count>
          {t("library.browse.count", { total: state.total })}
        </span>
      </div>

      {/* — the last cleanup's one-line notice (T 4.8): what was removed
          and, when chosen, how many files went with it — dismissible. — */}
      {cleanup.notice ? (
        <p
          className="text-muted-foreground flex items-center gap-2 text-xs"
          role="status"
          data-cleanup-notice={cleanup.notice.type}
        >
          <span>
            {cleanup.notice.type === "removed"
              ? cleanup.notice.files > 0
                ? t("library.cleanup.notice.removed_with_files", {
                    count: cleanup.notice.count,
                    files: cleanup.notice.files,
                  })
                : t("library.cleanup.notice.removed", { count: cleanup.notice.count })
              : t("library.cleanup.notice.orphan_deleted", { count: cleanup.notice.count })}
          </span>
          <AppButton
            variant="ghost"
            size="sm"
            className="h-6 text-xs"
            onClick={() => dispatchCleanup({ type: "notice-dismissed" })}
            data-cleanup-notice-dismiss="true"
          >
            {t("actions.close")}
          </AppButton>
        </p>
      ) : null}

      {/* — the covers-missing notice (A3 hostile state): quiet, favorite-
          tinted, no blame — the works themselves are safe. — */}
      {!isEmptyLibrary(state) && missingCovers > 0 ? (
        <p
          className="text-muted-foreground flex items-center gap-2 rounded-md border px-3 py-2 text-xs"
          role="status"
          data-covers-missing={missingCovers}
          style={{
            borderColor: "color-mix(in oklab, var(--favorite) 45%, var(--border))",
            background: "color-mix(in oklab, var(--favorite) 10%, var(--card))",
          }}
        >
          <ImageIcon className="text-favorite size-3.5 shrink-0" aria-hidden="true" />
          {t("library.browse.covers_missing", { count: missingCovers })}
        </p>
      ) : null}

      {/* — the tag filter row (FR-LB-10, the J8 tag view): every tag as a
          toggle chip; absent on the first-run empty library — */}
      {isEmptyLibrary(state) ? null : (
        <LibraryTagFilter
          tags={tags}
          selected={state.filters.tags}
          tagMatch={state.filters.tagMatch}
          onToggleTag={toggleTagFilter}
          onTagMatch={(match) => dispatch({ type: "filters-set", filters: { tagMatch: match } })}
          onManage={() =>
            dispatchOrganize({ type: "dialog-opened", dialog: { type: "manage-tags" } })
          }
        />
      )}

      {/* — the body: the groups sidebar (FR-LB-11, the J8 groups view) beside
          the result column; browsing a group is one more filter of the
          same query, so the search and the facets keep stacking on it — */}
      <div className="flex min-h-0 flex-1 gap-3">
        {sidebarVisible ? (
          <LibraryGroupSidebar
            groups={groups}
            activeGroupId={state.filters.groupId}
            onSelect={(groupId) => dispatch({ type: "filters-set", filters: { groupId } })}
            onCreate={() =>
              dispatchOrganize({ type: "dialog-opened", dialog: { type: "create-group" } })
            }
            onRename={(group) =>
              dispatchOrganize({
                type: "dialog-opened",
                dialog: { type: "rename", kind: "group", id: group.id, name: group.name },
              })
            }
            onDelete={(group) =>
              dispatchOrganize({
                type: "dialog-opened",
                dialog: {
                  type: "delete",
                  kind: "group",
                  id: group.id,
                  name: group.name,
                  count: group.entry_count,
                },
              })
            }
          />
        ) : null}
        <div className="relative flex min-h-0 min-w-0 flex-1 flex-col gap-3">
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
            <NoResultsGuidance searchActive={state.search !== ""} onClear={clearNarrowing} />
          ) : null}

          {/* — the windowed result area — */}
          {state.entries.length > 0 ? (
            <VirtualScroller
              resetKey={timeline ? "timeline" : state.view}
              rowCount={rowCount}
              estimatedRowHeight={
                timeline
                  ? TIMELINE_ROW_ESTIMATE_PX
                  : state.view === "grid"
                    ? GRID_ROW_ESTIMATE_PX
                    : LIST_ROW_ESTIMATE_PX
              }
              overscan={timeline || state.view === "list" ? LIST_OVERSCAN : GRID_OVERSCAN}
              renderRow={renderRow}
              onViewportWidth={handleViewportWidth}
              scrollAttribute="data-browse-scroll"
              anchorRef={scrollAnchorRef}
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
                  {/* The floating bar covers the grid's bottom edge while the
                  organize mode is on; a matching spacer keeps the last
                  row reachable beneath it. */}
                  {organize.selecting ? (
                    <div style={{ height: ORGANIZE_BAR_SPACE_PX }} aria-hidden="true" />
                  ) : null}
                </>
              }
            />
          ) : null}
          {organize.selecting ? (
            <LibraryOrganizeBar
              selectedCount={organize.selected.length}
              matchCount={state.total}
              busy={organize.busy}
              onSelectAll={() => void selectAllMatches()}
              onClear={() => dispatchOrganize({ type: "selection-cleared" })}
              onTag={() => dispatchOrganize({ type: "dialog-opened", dialog: { type: "tag" } })}
              onGroup={() => dispatchOrganize({ type: "dialog-opened", dialog: { type: "group" } })}
              onRemove={requestRemoveSelection}
            />
          ) : null}
        </div>
      </div>

      {/* — the organize dialogs (T U.17a / FR-LB-10 + FR-LB-11): the tag
       * and group editors for the selection, the tag manager, the name
       * prompt, and the IA-05 delete confirmation. One at a time (the
       * reducer holds a single dialog); each is pure presentation over
       * the organize state. — */}
      {shownDialog?.type === "tag" ? (
        <OrganizeTagDialog
          state={organize}
          tags={tags}
          membershipOf={tagMembershipOf}
          onToggle={toggleTag}
          onNewDraft={(value) => dispatchOrganize({ type: "new-draft-changed", value })}
          onSubmitNew={submitNewTag}
          onClose={closeOrganizeDialog}
        />
      ) : null}
      {shownDialog?.type === "group" ? (
        <OrganizeGroupDialog
          state={organize}
          groups={groups}
          membershipOf={groupMembershipOf}
          onToggle={toggleGroup}
          onNewDraft={(value) => dispatchOrganize({ type: "new-draft-changed", value })}
          onSubmitNew={submitNewGroup}
          onClose={closeOrganizeDialog}
        />
      ) : null}
      {shownDialog?.type === "manage-tags" ? (
        <OrganizeManageTagsDialog
          tags={tags}
          onRename={(tag) =>
            dispatchOrganize({
              type: "dialog-opened",
              dialog: { type: "rename", kind: "tag", id: tag.id, name: tag.name },
            })
          }
          onDelete={(tag) =>
            dispatchOrganize({
              type: "dialog-opened",
              dialog: {
                type: "delete",
                kind: "tag",
                id: tag.id,
                name: tag.name,
                count: tag.entry_count,
              },
            })
          }
          onClose={closeOrganizeDialog}
        />
      ) : null}
      {shownDialog?.type === "rename" || shownDialog?.type === "create-group" ? (
        <OrganizeNameDialog
          dialog={shownDialog}
          state={organize}
          onDraft={(value) => dispatchOrganize({ type: "draft-changed", value })}
          onSubmit={submitName}
          onClose={closeOrganizeDialog}
        />
      ) : null}
      {shownDialog?.type === "delete" ? (
        <OrganizeDeleteDialog
          dialog={shownDialog}
          state={organize}
          onConfirm={confirmDelete}
          onClose={closeOrganizeDialog}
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
      {/* — the cleanup confirmation (T 4.8 / FR-LB-09, IA-05): the second
          step before a removal or an orphan deletion — */}
      <LibraryCleanupDialog
        state={cleanup}
        onToggleDeleteFiles={(value) => dispatchCleanup({ type: "delete-files-toggled", value })}
        onConfirm={() => void confirmCleanup()}
        onClose={() => dispatchCleanup({ type: "dialog-closed" })}
      />
      <VerifyDialog
        state={verify}
        onVerify={openVerify}
        onRedownload={runRedownload}
        onRegisterOrphan={registerOneOrphan}
        onRegisterAll={registerAllOrphans}
        onRemoveMissing={() =>
          dispatchCleanup({
            type: "entries-remove-requested",
            keys: (verify.report?.missing ?? []).map((entry) => ({
              platform: entry.platform,
              work_id: entry.work_id,
            })),
            source: "missing",
          })
        }
        onDeleteOrphan={(directory, fileCount) =>
          dispatchCleanup({ type: "orphan-delete-requested", directory, fileCount })
        }
        onClose={() => dispatchVerify({ type: "closed" })}
      />
      {/* — the detail panel (T U.17b / FR-LB-12, J8 step 2b): the side sheet
       * over the browse. Its reconcile entry opens the verify dialog;
       * closing after "no longer in the library" refreshes the rows. — */}
      <LibraryDetailPanel
        state={detail}
        groups={groups}
        libraryRoot={libraryRoot}
        dispatch={dispatchDetail}
        onClose={closeDetail}
        onVerify={openVerify}
        onOpenFolder={openWorkFolder}
      />
    </section>
  );
}

// ---------------------------------------------------------------------------
// The cards and rows (memoized — scroll updates positions, not contents)
// ---------------------------------------------------------------------------

/** What a card / row needs from the browse to take part in organizing
 * (T U.17a). The callbacks are stable and take the entry key, so a
 * memoized card re-renders only when its own selection state moves. */
export interface OrganizableProps {
  /** The multi-select mode is on: the card is its own selection toggle. */
  selecting: boolean;
  /** The entry is in the selection. */
  selected: boolean;
  /** The card toggled in the organize mode. */
  onToggle: (key: LibraryEntryKey) => void;
  /** The card's direct tag action (outside the organize mode). */
  onTag: (key: LibraryEntryKey) => void;
  /** The card's direct group action (outside the organize mode). */
  onGroup: (key: LibraryEntryKey) => void;
  /** Opens the detail panel for the card (T U.17b / FR-LB-12). Optional:
   * a card rendered without it (the organize suites' subjects) has no
   * open entry. */
  onOpen?: (entry: LibraryEntryDto) => void;
}

/** The entry's tag badges (FR-LB-10): every tag it carries — the badge
 * the J8 step 4a card shows the moment a tag lands. */
function EntryTagBadges({ tags }: { tags: readonly string[] }) {
  const { t } = useTranslation();
  if (tags.length === 0) return null;
  return (
    <div
      className="flex flex-wrap gap-1"
      role="list"
      aria-label={t("library.organize.card_tags_label")}
      data-entry-tags={tags.join(",")}
    >
      {tags.map((tag) => (
        <AppBadge key={tag} tone="muted" role="listitem">
          {tag}
        </AppBadge>
      ))}
    </div>
  );
}

/** A card's two direct organize entries (J8 step 4 from a single card):
 * tag it / add it to a group. Quiet icons — the entries stay secondary
 * to browsing the grid. PB-4 (M6 T6.5): the layer mounts only while the
 * card is hovered or carries keyboard focus and unmounts on leave — the
 * virtual list keeps no resting action DOM. It sits above the card's
 * open-details overlay (`z-20`), so both stay reachable.
 * T 6.1: the same layer is the touch more-menu (long-press); the
 * `data-card-more` surface marks the dismissal boundary and the
 * `card-action-button` class carries the coarse-pointer touch-target
 * floor (index.css). */
export function CardOrganizeActions({
  entry,
  onTag,
  onGroup,
}: {
  entry: LibraryEntryDto;
  onTag: (key: LibraryEntryKey) => void;
  onGroup: (key: LibraryEntryKey) => void;
}) {
  const { t } = useTranslation();
  const key = keyOf(entry);
  return (
    <div data-card-more="true" className="animate-in fade-in flex items-center gap-1 duration-150">
      <AppButton
        variant="ghost"
        size="icon"
        className="bg-popover/90 text-foreground hover:bg-popover card-action-button size-7 rounded-full shadow-elevation-1"
        aria-label={t("library.organize.card_tag")}
        title={t("library.organize.card_tag")}
        onClick={() => onTag(key)}
        data-card-tag={entry.work_id}
      >
        <TagsIcon className="size-3.5" aria-hidden="true" />
      </AppButton>
      <AppButton
        variant="ghost"
        size="icon"
        className="bg-popover/90 text-foreground hover:bg-popover card-action-button size-7 rounded-full shadow-elevation-1"
        aria-label={t("library.organize.card_group")}
        title={t("library.organize.card_group")}
        onClick={() => onGroup(key)}
        data-card-group={entry.work_id}
      >
        <FolderPlusIcon className="size-3.5" aria-hidden="true" />
      </AppButton>
    </div>
  );
}

/** The media-type face of a coverless placeholder (A3 hostile state,
 * the jellyfin missing-art idea): a lucide glyph per work type. */
function mediaIconOf(mediaType: string): LucideIcon {
  if (mediaType === "image_gallery") return ImagesIcon;
  if (mediaType === "image") return ImageIcon;
  return VideoIcon;
}

/** One grid card: the thumbnail, the title, the tags, the author, the
 * badges — and, in the organize mode, the whole card as its selection
 * toggle (an overlay button: the content underneath stays as it is). */
/**
 * One card/row's action-layer gesture wiring (Phase 6 T 6.1, FR-MD-01
 * A3): the PB-4 mount inputs (hover + keyboard focus) plus the touch
 * long-press lane. The decisions are the pure module's (long-press.ts,
 * table-tested there) — this hook only owns the DOM events: the
 * pointer capability query (`(hover: hover)` — capability detection,
 * never UA sniffing), the press timer, the move-distance sample, and
 * the document-level dismissal while the more-menu is engaged.
 * Desktop keeps the exact hover truth table; a touch-first pointer
 * mounts the layer only through the long-press engagement.
 */
function useCardActionGestures(selecting: boolean) {
  // The pointer capability: hover-capable pointers keep the hover
  // layer; touch-first pointers route through long-press. Starts
  // hover-capable (the SSR default — nothing mounts before the events
  // anyway) and syncs to the media query on mount. An environment
  // without matchMedia at all (bare jsdom) keeps the default rather
  // than throwing — the hover layer was the pre-T 6.1 behavior there.
  const [hoverCapable, setHoverCapable] = useState(true);
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const media = window.matchMedia("(hover: hover)");
    const onChange = () => setHoverCapable(media.matches);
    onChange();
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);

  // PB-4's mount inputs (hover + keyboard focus).
  const [hovered, setHovered] = useState(false);
  const [focusWithin, setFocusWithin] = useState(false);

  // The long-press gesture state (the pure machine's phase).
  const [phase, setPhase] = useState<PressPhase>("idle");
  const pressOrigin = useRef<{ x: number; y: number } | null>(null);
  const pressTimer = useRef<number | null>(null);
  const clearPressTimer = () => {
    if (pressTimer.current !== null) {
      window.clearTimeout(pressTimer.current);
      pressTimer.current = null;
    }
  };
  useEffect(() => clearPressTimer, []);

  const onPointerDown = (event: React.PointerEvent<HTMLElement>) => {
    // A down on the open more-menu's own buttons is its own interaction.
    if ((event.target as Element).closest?.("[data-card-more]")) return;
    // The long-press lane is a touch lane; mouse presses are the
    // desktop's click path (the hover layer's territory).
    if (event.pointerType === "mouse") return;
    pressOrigin.current = { x: event.clientX, y: event.clientY };
    setPhase((current) => nextPressPhase(current, { type: "down" }));
    clearPressTimer();
    pressTimer.current = window.setTimeout(() => {
      setPhase((current) => nextPressPhase(current, { type: "timer" }));
    }, LONG_PRESS_MS);
  };
  const onPointerMove = (event: React.PointerEvent<HTMLElement>) => {
    const origin = pressOrigin.current;
    if (!origin) return;
    const movedPx = Math.hypot(event.clientX - origin.x, event.clientY - origin.y);
    setPhase((current) => nextPressPhase(current, { type: "move", movedPx }));
  };
  const onPointerEnd = (kind: "up" | "cancel") => () => {
    clearPressTimer();
    pressOrigin.current = null;
    setPhase((current) => nextPressPhase(current, { type: kind }));
  };
  // While the more-menu is engaged, a pointerdown outside it dismisses
  // (capture phase, so it lands before any card's own re-press; a down
  // on the menu's buttons is filtered). The listener exists only while
  // the menu is mounted — PB-4's discipline applies to listeners too.
  useEffect(() => {
    if (phase !== "engaged") return;
    const onDocDown = (event: PointerEvent) => {
      const target = event.target as Element | null;
      if (target?.closest?.("[data-card-more]")) return;
      pressOrigin.current = null;
      setPhase("idle");
    };
    document.addEventListener("pointerdown", onDocDown, true);
    return () => document.removeEventListener("pointerdown", onDocDown, true);
  }, [phase]);

  const layerVisible = cardActionLayerMount({
    hovered,
    focusWithin,
    selecting,
    pressEngaged: pressEngaged(phase),
    hoverCapable,
  });

  return {
    layerVisible,
    cardProps: {
      onMouseEnter: () => setHovered(true),
      onMouseLeave: () => setHovered(false),
      onFocus: () => setFocusWithin(true),
      onBlur: (event: React.FocusEvent<HTMLElement>) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setFocusWithin(false);
        }
      },
      onPointerDown,
      onPointerMove,
      onPointerUp: onPointerEnd("up"),
      onPointerCancel: onPointerEnd("cancel"),
      // Touch-first pointers: the native long-press context menu would
      // fight our more-menu — suppress it (the desktop's menu stays).
      onContextMenu: (event: React.MouseEvent<HTMLElement>) => {
        if (!hoverCapable || phase !== "idle") event.preventDefault();
      },
    },
  };
}

export const LibraryCard = memo(function LibraryCard({
  entry,
  selecting,
  selected,
  onToggle,
  onTag,
  onGroup,
  onOpen,
}: { entry: LibraryEntryDto } & OrganizableProps) {
  const { t } = useTranslation();
  const mode = modeKey(entry.mode);
  const key = keyOf(entry);
  // PB-4 + T 6.1: the action layer's mount inputs (hover + keyboard
  // focus + the touch long-press lane). The decision is the pure
  // module's (long-press.ts); this is only the wiring.
  const { layerVisible, cardProps } = useCardActionGestures(selecting);
  return (
    <div
      className={cn(
        "group pressable-card bg-card text-card-foreground shadow-elevation-1 relative flex flex-col gap-2 rounded-lg border p-card-pad",
        selected && "border-primary ring-primary/40 ring-2",
      )}
      data-entry-platform={entry.platform}
      data-entry-work-id={entry.work_id}
      data-entry-selected={selected ? "true" : "false"}
      {...cardProps}
    >
      {/* The hover elevation is an opacity-animated shadow overlay (A4:
          transform/opacity only, 180ms ease-out). */}
      <span
        aria-hidden="true"
        className="shadow-elevation-2 pointer-events-none absolute inset-0 rounded-lg opacity-0 transition-opacity duration-180 ease-out group-hover:opacity-100"
      />
      <LibraryCover entry={entry} aspect="square" />
      <p className="line-clamp-2 text-sm leading-snug font-medium">{entryTitle(entry)}</p>
      <EntryTagBadges tags={entry.tags} />
      <div className="flex items-center justify-between gap-1">
        <span className="text-muted-foreground truncate text-xs">{entry.author_name}</span>
        <AppBadge>{t(typeKey(entry.media_type))}</AppBadge>
      </div>
      <div className="flex items-center justify-between gap-1">
        <span className="text-muted-foreground text-xs">{entryDate(entry)}</span>
        {mode ? <AppBadge tone="muted">{t(mode)}</AppBadge> : null}
      </div>
      {layerVisible ? (
        <div className="absolute top-2 right-2 z-20">
          <CardOrganizeActions entry={entry} onTag={onTag} onGroup={onGroup} />
        </div>
      ) : null}
      {selecting ? (
        <>
          <AppButton
            variant="ghost"
            className="absolute inset-0 z-10 h-auto w-auto rounded-lg p-0 hover:bg-accent/10"
            aria-pressed={selected}
            aria-label={`${t("library.organize.card_toggle")}: ${entryTitle(entry)}`}
            onClick={() => onToggle(key)}
            data-organize-toggle={entry.work_id}
          />
          <span
            className={cn(
              "absolute top-3 left-3 z-20 flex size-5 items-center justify-center rounded-full border",
              // Unselected reads as an outlined ring on either theme — a
              // clear interior over the cover, no fill (the L4 walk showed
              // a dark dot with the card's own background).
              selected
                ? "border-primary bg-primary text-primary-foreground"
                : "border-2 border-background",
            )}
            aria-hidden="true"
            data-entry-check={selected ? "true" : "false"}
          >
            {selected ? <CheckIcon className="size-3" /> : null}
          </span>
        </>
      ) : onOpen ? (
        // Outside the organize mode the whole card opens the detail panel
        // (J8 step 2b); the two organize icons above the overlay stay
        // their own targets.
        <AppButton
          variant="ghost"
          className="absolute inset-0 z-10 h-auto w-auto rounded-lg p-0 hover:bg-accent/10"
          aria-label={t("library.detail.open_entry", { title: entryTitle(entry) })}
          onClick={() => onOpen(entry)}
          data-detail-open={entry.work_id}
        />
      ) : null}
    </div>
  );
});

/** One list row: the thumbnail, the title, the author, the tags, the
 * badges, the date — and the organize mode's leading selection toggle. */
export const LibraryRow = memo(function LibraryRow({
  entry,
  selecting,
  selected,
  onToggle,
  onTag,
  onGroup,
  onOpen,
}: { entry: LibraryEntryDto } & OrganizableProps) {
  const { t } = useTranslation();
  const mode = modeKey(entry.mode);
  const platform = platformKey(entry.platform);
  const key = keyOf(entry);
  // PB-4 + T 6.1: the row shares the card's gesture wiring (the pure
  // module's decision; this is only the wiring).
  const { layerVisible, cardProps } = useCardActionGestures(selecting);
  return (
    <div
      className={cn(
        "group pressable-card bg-card text-card-foreground relative flex items-center gap-3 rounded-lg border p-card-pad",
        selected && "border-primary ring-primary/40 ring-2",
      )}
      data-entry-platform={entry.platform}
      data-entry-work-id={entry.work_id}
      data-entry-selected={selected ? "true" : "false"}
      {...cardProps}
    >
      <span
        aria-hidden="true"
        className="shadow-elevation-2 pointer-events-none absolute inset-0 rounded-lg opacity-0 transition-opacity duration-180 ease-out group-hover:opacity-100"
      />
      {selecting ? (
        <AppButton
          variant="ghost"
          size="icon"
          className={cn("size-7 shrink-0", selected && "text-primary")}
          aria-pressed={selected}
          aria-label={`${t("library.organize.card_toggle")}: ${entryTitle(entry)}`}
          onClick={() => onToggle(key)}
          data-organize-toggle={entry.work_id}
        >
          {selected ? <CheckIcon className="size-4" aria-hidden="true" /> : null}
        </AppButton>
      ) : null}
      <LibraryCover entry={entry} aspect="thumb" />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <p className="truncate text-sm font-medium">{entryTitle(entry)}</p>
        <div className="text-muted-foreground flex items-center gap-2 text-xs">
          <span className="truncate">{entry.author_name}</span>
          <span className="truncate">{platform ? t(platform) : entry.platform}</span>
        </div>
        <EntryTagBadges tags={entry.tags} />
      </div>
      <div className="flex shrink-0 items-center gap-1">
        <AppBadge>{t(typeKey(entry.media_type))}</AppBadge>
        {mode ? <AppBadge tone="muted">{t(mode)}</AppBadge> : null}
        <span className="text-muted-foreground text-xs">{entryDate(entry)}</span>
      </div>
      {layerVisible ? (
        <div className="absolute top-1/2 right-2 z-20 -translate-y-1/2">
          <CardOrganizeActions entry={entry} onTag={onTag} onGroup={onGroup} />
        </div>
      ) : null}
      {selecting || !onOpen ? null : (
        // The row opens the detail panel as the card does (J8 step 2b).
        <AppButton
          variant="ghost"
          className="absolute inset-0 z-10 h-auto w-auto rounded-lg p-0 hover:bg-accent/10"
          aria-label={t("library.detail.open_entry", { title: entryTitle(entry) })}
          onClick={() => onOpen(entry)}
          data-detail-open={entry.work_id}
        />
      )}
    </div>
  );
});

/** One cover's render face (A3): the cached image, the type-icon
 * placeholder (no cover file), the loading ground, or the failed face
 * with its retry way out. */
type CoverFace =
  | { status: "missing" }
  | { status: "loading" }
  | { status: "ready"; url: string }
  | { status: "failed" };

/** The card/row thumbnail: the cover file fetched once and cached; its
 * sampled dominant tone becomes the CSS color ground (PB-3 — no hash
 * dependency, one 8×8 canvas sample per path). A missing cover is the
 * media-type icon over a theme-tinted field, never a gray block; a
 * failed read offers the retry (the hostile state's way out). */
function LibraryCover({ entry, aspect }: { entry: LibraryEntryDto; aspect: "square" | "thumb" }) {
  const { t } = useTranslation();
  const path = coverFileOf(entry);
  const [attempt, setAttempt] = useState(0);
  const [face, setFace] = useState<CoverFace>(() => {
    if (!path) return { status: "missing" };
    const cached = cachedCover(path);
    return cached ? { status: "ready", url: cached } : { status: "loading" };
  });
  const [tone, setTone] = useState<string | null>(() => (path ? cachedTone(path) : null));

  useEffect(() => {
    if (!path) {
      setFace({ status: "missing" });
      return;
    }
    const cached = cachedCover(path);
    if (cached) {
      setFace({ status: "ready", url: cached });
      return;
    }
    let disposed = false;
    setFace({ status: "loading" });
    readLibraryFile(path)
      .then((file) => {
        if (disposed) return;
        const url = `data:${file.mime};base64,${file.data}`;
        rememberCover(path, url);
        setFace({ status: "ready", url });
      })
      .catch(() => {
        if (!disposed) setFace({ status: "failed" });
      });
    return () => {
      disposed = true;
    };
  }, [path, attempt]);

  // The tone sample rides the cached bytes (one canvas draw per path);
  // a failure keeps the theme-tinted ground — never an error face.
  useEffect(() => {
    if (face.status !== "ready" || !path) return;
    const known = cachedTone(path);
    if (known) {
      setTone(known);
      return;
    }
    let disposed = false;
    void sampleCoverTone(face.url).then((sampled) => {
      if (disposed || sampled === null) return;
      rememberTone(path, sampled);
      setTone(sampled);
    });
    return () => {
      disposed = true;
    };
  }, [face, path]);

  const shape =
    aspect === "square" ? "aspect-square w-full rounded-md" : "size-14 shrink-0 rounded-md";
  if (face.status === "ready") {
    return (
      <img
        src={face.url}
        alt=""
        loading="lazy"
        className={`object-cover ${shape}`}
        style={tone === null ? undefined : { backgroundColor: tone }}
        data-cover-state="ready"
      />
    );
  }
  if (face.status === "failed") {
    return (
      <div
        className={`bg-secondary flex flex-col items-center justify-center gap-1 border border-dashed ${shape}`}
        data-cover-state="failed"
      >
        <TriangleAlertIcon className="text-muted-foreground size-4" aria-hidden="true" />
        {aspect === "square" ? (
          <>
            <span className="text-muted-foreground text-xs">{t("library.cover.failed")}</span>
            <button
              type="button"
              className="text-primary relative z-20 text-xs underline"
              onClick={() => setAttempt((value) => value + 1)}
              data-cover-retry={entry.work_id}
            >
              {t("library.cover.retry")}
            </button>
          </>
        ) : null}
      </div>
    );
  }
  // missing / loading: the media-type glyph over the theme-tinted field.
  const Icon = mediaIconOf(entry.media_type);
  return (
    <div
      className={`flex flex-col items-center justify-center gap-1 ${shape}`}
      style={{ background: "color-mix(in oklab, var(--primary) 10%, var(--secondary))" }}
      data-cover-state={face.status}
    >
      <Icon className="text-primary size-5" aria-hidden="true" />
      {aspect === "square" && face.status === "missing" ? (
        <span className="text-muted-foreground text-xs">{t("library.cover.missing")}</span>
      ) : null}
    </div>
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
      className="grid grid-cols-[repeat(auto-fill,minmax(var(--card-min),1fr))] gap-grid-gap"
      role="status"
      aria-label={t("library.browse.skeleton_label")}
    >
      {Array.from({ length: SKELETON_CARDS }, (_, index) => (
        <div
          key={index}
          className="bg-card flex flex-col gap-2 rounded-lg border p-card-pad"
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
 * The first-run empty library (feedback §3; M6 T6.5 A3's memory-keeper
 * voice, the approved mockup's form): the brand glow tile, the quiet
 * welcome, the direct paste action (T U.6 / UX-R1-13 — straight at the
 * smart bar), the J6 restore entry, and the supported-link hint. The
 * data hooks and the paste/restore contracts are unchanged.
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
    <div className="flex flex-1 items-center justify-center py-10" data-empty-library="true">
      <div className="flex max-w-[30rem] flex-col items-center gap-3 px-6 text-center">
        <div
          className="text-brand-foreground flex size-24 items-center justify-center rounded-[1.75rem] shadow-elevation-2"
          style={{ background: "linear-gradient(135deg, var(--brand-from), var(--brand-to))" }}
          aria-hidden="true"
        >
          <BrandLogo className="size-[3.25rem]" />
        </div>
        <h2 className="text-2xl leading-snug font-semibold">{t("library.empty.quiet_title")}</h2>
        <p className="text-muted-foreground text-sm leading-relaxed">
          {t("library.empty.quiet_desc")}
        </p>
        <div className="mt-2 flex flex-wrap items-center justify-center gap-2">
          {/* The direct action (the main journey's entry): the default
              form focuses the smart bar; the sample form (the dev lane)
              fills it with the sample link and focuses it (the Enter
              after that finishes the J1 journey offline). Primary weight:
              the first-run CTA; the restore entry stays the quiet
              outline. */}
          <AppButton
            data-empty-paste-entry="true"
            onClick={() => emptyPasteClick(sampleUrl, onSmartBarFocus, onSmartBarFill)}
          >
            {sampleUrl !== null ? t("library.empty.try_sample") : t("library.empty.paste_first")}
          </AppButton>
          <AppButton variant="outline" onClick={onRestore} data-restore-entry="true">
            {t("library.browse.empty.restore")}
          </AppButton>
        </div>
        <p className="text-muted-foreground text-xs leading-relaxed">
          {t("library.empty.platforms_hint")}
        </p>
        <p className="text-muted-foreground text-xs">{t("library.browse.empty.restore_hint")}</p>
      </div>
    </div>
  );
}

/**
 * The narrowed no-results state (M6 T6.5 A3's three-way split): the
 * search found nothing vs the filters narrowed everything away — each
 * with its own memory-keeper copy and the same clear way out.
 */
export function NoResultsGuidance({
  searchActive,
  onClear,
}: {
  /** true = the committed search is the narrowing face; false = filters. */
  searchActive: boolean;
  onClear: () => void;
}) {
  const { t } = useTranslation();
  const Icon = searchActive ? SearchXIcon : FilterXIcon;
  return (
    <div
      className="bg-secondary/40 flex flex-col items-center gap-2 rounded-lg border p-8 text-center"
      data-no-results={searchActive ? "search" : "filter"}
    >
      <Icon className="text-muted-foreground size-6" aria-hidden="true" />
      <p className="text-sm font-medium">
        {t(searchActive ? "library.browse.no_search.title" : "library.browse.no_filter.title")}
      </p>
      <p className="text-muted-foreground text-sm">
        {t(searchActive ? "library.browse.no_search.desc" : "library.browse.no_filter.desc")}
      </p>
      <AppButton variant="outline" size="sm" onClick={onClear} data-no-results-clear="true">
        {t("library.browse.no_results.clear")}
      </AppButton>
    </div>
  );
}

/** The timeline's date group header (A2 stream): the bucket's localized
 * label, the group's count, and the quiet rule line. */
export function TimelineHeader({ group }: { group: TimelineGroup }) {
  const { t, i18n } = useTranslation();
  const bucket = group.bucket;
  const dayFormat = new Intl.DateTimeFormat(i18n.language, { month: "long", day: "numeric" });
  const monthFormat = new Intl.DateTimeFormat(i18n.language, { month: "long" });
  const PART_KEYS = {
    early: "library.timeline.part_early",
    mid: "library.timeline.part_mid",
    late: "library.timeline.part_late",
  } as const;
  let label: string;
  switch (bucket.kind) {
    case "today":
      label = t("library.timeline.today", { date: dayFormat.format(bucket.at) });
      break;
    case "yesterday":
      label = t("library.timeline.yesterday", { date: dayFormat.format(bucket.at) });
      break;
    case "week":
      label = t("library.timeline.week", { date: dayFormat.format(bucket.at) });
      break;
    case "month-part":
      label = t("library.timeline.month_part", {
        month: monthFormat.format(bucket.at),
        part: t(PART_KEYS[bucket.part]),
      });
      break;
    case "month":
      label = t("library.timeline.month", { month: monthFormat.format(bucket.at) });
      break;
    case "month-year":
      label = t("library.timeline.month_year", {
        month: monthFormat.format(bucket.at),
        year: new Date(bucket.at).getFullYear(),
      });
      break;
    case "unknown":
      label = t("library.timeline.unknown");
      break;
  }
  return (
    <div
      className="flex items-center gap-2.5 pt-2 pb-1.5 text-sm font-semibold"
      data-timeline-header={bucket.kind}
    >
      <span>{label}</span>
      <span className="text-muted-foreground text-xs font-normal">
        {t("library.timeline.count", { count: group.entries.length })}
      </span>
      <span aria-hidden="true" className="bg-border h-px flex-1" />
    </div>
  );
}
