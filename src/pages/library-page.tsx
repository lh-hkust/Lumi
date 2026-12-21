import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useReducer,
  useRef,
  useState,
  type Dispatch,
} from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router";
import { LoaderCircleIcon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { AppInput } from "@/components/app/app-input";
import { AppProgress } from "@/components/app/app-progress";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { AppSwitch } from "@/components/app/app-switch";
import { AppToast } from "@/components/app/app-toast";
import { BatchCreateCard } from "@/components/batch-create-card";
import { LibraryBrowser } from "@/components/library-browser";
import { SmartBarHistory } from "@/components/smart-bar-history";
import { typeKey } from "@/lib/library";
import { loadDownloadDefaults, QUALITY_VALUES } from "@/lib/download-defaults";
import { errorKey, SWITCH_ROWS } from "@/lib/journey-copy";
import {
  enterAction,
  formatBytes,
  initialJourneyState,
  isTerminalStatus,
  isVariantProbe,
  journeyReducer,
  modeOfKind,
  progressFraction,
  recognizedUrl,
  runDisplayName,
  type JourneyEvent,
  type JourneyState,
  type RunView,
} from "@/lib/journey-state";
import {
  createListTask,
  freshInstallOptions,
  getPasteHistory,
  listWorkRuns,
  onRunProgress,
  previewNaming,
  previewWork,
  probeListing,
  recordPasteHistory,
  revealPath,
  startSingleWork,
  type ListingProbe,
  type NamingSample,
  type PasteHistoryEntry,
  type PreviewCard,
} from "@/lib/acquisition";
import {
  historyActiveSet,
  historyBlurred,
  historyCommitUrl,
  historyFocused,
  historyInputSet,
  historyKeyDown,
  initialPasteHistoryMenuState,
  type PasteHistoryMenuState,
} from "@/lib/paste-history-state";
import { pickerTrigger } from "@/lib/schedule-picker";
import { createScheduledTask } from "@/lib/schedules";

// The library page (T 1.9 / J1 → T 2.8 → T 2.6): the home page — the
// resident smart bar with its two card forms (the J1 preview card for
// single-work links; the J2 author/variant card for listing links —
// T 2.6's dual-form routing), the config drawers, the in-progress
// entries, the completion toasts (all J1, M1-accepted, kept intact),
// plus the full library browse below (T 2.8: filters, search, the dual
// view, the windowed 1000-entry grid — `LibraryBrowser`). The journey's
// state transitions live in the pure reducer
// (`src/lib/journey-state.ts`); the browse's in its own
// (`src/lib/library-browse-state.ts`) — this page composes the two.

/** The naming preview's debounce (a local pure computation, still IPC). */
const NAMING_PREVIEW_DEBOUNCE_MS = 250;

/** The work types → type-badge locale keys live in `src/lib/library.ts`
 * (shared with the browse cards). */

/** The non-terminal run phases → locale keys (downloading interpolates). */
const PHASE_KEYS = {
  pending: "library.run.phase_pending",
  parsing: "library.run.phase_parsing",
  fetching: "library.run.phase_fetching",
  registering: "library.run.phase_registering",
} as const;

/** The registration outcomes → locale keys (the engine's stable codes). */
const REGISTER_KEYS = {
  created: "library.details.register.created",
  skipped: "library.details.register.skipped",
  conflict: "library.details.register.conflict",
} as const;

/** The create toast's display name (T 2.6): the author's nickname, the
 * variant page's id, else the pasted url (i18n-free — the toast's
 * message wraps it). */
function probeTitle(probe: ListingProbe, url: string): string {
  const nickname = probe.author?.nickname?.trim();
  if (nickname) return nickname;
  return probe.reference_id || url;
}

/** The locale key of a registration outcome. */
function registerKey(code: string): (typeof REGISTER_KEYS)[keyof typeof REGISTER_KEYS] {
  return REGISTER_KEYS[code as keyof typeof REGISTER_KEYS] ?? "library.details.register.created";
}

export function LibraryPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [state, dispatch] = useReducer(journeyReducer, freshInstallOptions(), initialJourneyState);
  const [detailsRunId, setDetailsRunId] = useState<number | null>(null);
  // The in-flight preview's url — a stale-answer guard beside the
  // reducer's own (the reducer only accepts the bar's in-flight url).
  const previewInFlight = useRef<string | null>(null);
  // The in-flight listing probe's url — the J2 route's own guard (the
  // preview→probe handoff swaps which guard is armed).
  const listingInFlight = useRef<string | null>(null);

  // — the smart bar's paste history (T U.14 / UX-R1-08, IA §3): the
  // recognized URLs' newest-first list (the engine-side dedup
  // float-up + LRU cap own the data; this is the dropdown's copy) plus
  // the dropdown's open/active machine (the pure
  // `lib/paste-history-state` module — this page only wires events).
  const [history, setHistory] = useState<PasteHistoryEntry[]>([]);
  const [historyMenu, setHistoryMenu] = useState<PasteHistoryMenuState>(
    initialPasteHistoryMenuState,
  );
  const historyListboxId = useId();
  // The last URL this mount recorded — keeps the record effect
  // idempotent across the bar's internal state changes (mode tabs,
  // drawers) while never blocking a re-record after a failure.
  const lastRecordedUrl = useRef<string | null>(null);

  // The history load on mount: best-effort — a failed read (no bridge,
  // a corrupted row) warns and leaves the bar history-less; the feature
  // is a convenience, never a journey blocker.
  useEffect(() => {
    let disposed = false;
    getPasteHistory()
      .then((entries) => {
        if (!disposed) setHistory(entries);
      })
      .catch((error: { code?: string }) => {
        if (!disposed) {
          console.warn("[library-page] the paste history could not be read", error);
        }
      });
    return () => {
      disposed = true;
    };
  }, []);

  // The persisted download defaults seed the session options (T U.15,
  // A1): the J1/J2/J5 flows freeze `state.options` into every task, so
  // the session starts from what the settings page saved instead of the
  // compiled-in fresh-install snapshot. The reducer applies the seed only
  // while the session is untouched (`defaults-loaded` / `optionsTouched`)
  // — a drawer edit made before this answer lands is the user's own
  // choice and stays. Best-effort: without the bridge, or on an
  // unreadable row, the answer keeps the fresh-install defaults (the
  // loader's own tolerance), and the journey is never blocked.
  useEffect(() => {
    let disposed = false;
    loadDownloadDefaults()
      .then((options) => {
        if (!disposed) dispatch({ type: "defaults-loaded", options });
      })
      .catch((error: unknown) => {
        if (!disposed) {
          console.warn("[library-page] the download defaults could not be read", error);
        }
      });
    return () => {
      disposed = true;
    };
  }, []);

  // The bar's text mirror: every input change re-derives the dropdown's
  // open arm (focused + empty + non-empty history). This mirrors all
  // `input` writers — typing, the reducer's own collapses
  // (collect/create clear the bar), and a committed history URL — so
  // the dropdown opens on a cleared bar and closes on any text (typing
  // is the paste journey, never filtering).
  useEffect(() => {
    setHistoryMenu((menu) => historyInputSet(menu, state.input, history.length));
  }, [state.input, history.length]);

  // The recognition-success recording (T U.14, IA §3): the pure
  // `recognizedUrl` signal — a resolved work card (J1 `previewed`) or
  // author/variant card (J2 `author-card`) — records the URL through
  // the engine-side dedup/cap. Best-effort: a failed record warns and
  // keeps the current list (the journey is unaffected). The
  // last-recorded guard collapses the record to once per recognition
  // (the bar's internal card-state changes — mode tabs, drawers —
  // never re-record), and clears whenever the journey leaves the
  // card states, so a re-recognition within the session floats the
  // URL to the history's head again.
  useEffect(() => {
    const url = recognizedUrl(state.bar);
    if (url === null) {
      lastRecordedUrl.current = null;
      return;
    }
    if (lastRecordedUrl.current === url) return;
    let disposed = false;
    recordPasteHistory(url).then(
      (next) => {
        lastRecordedUrl.current = url;
        if (!disposed) setHistory(next);
      },
      (error: { code?: string }) => {
        if (!disposed) {
          console.warn("[library-page] the recognized URL could not be recorded", error);
        }
      },
    );
    return () => {
      disposed = true;
    };
  }, [state.bar]);

  // — the J2 listing probe (T 2.6, J2 steps 1–2): the author/variant
  // card's data — visibility per mode plus the author profile. The
  // reducer owns the state transitions; this owns the IPC and the
  // stale-answer guard.
  const startListingProbe = useCallback((rawUrl: string) => {
    const url = rawUrl.trim();
    if (!url) return;
    listingInFlight.current = url;
    previewInFlight.current = null;
    dispatch({ type: "listing-probe-started", url });
    probeListing(url)
      .then((probe) => {
        if (listingInFlight.current !== url) return;
        dispatch({ type: "listing-probe-resolved", url, probe });
      })
      .catch((error: { code?: string }) => {
        if (listingInFlight.current !== url) return;
        dispatch({ type: "listing-probe-failed", url, code: error.code ?? "network" });
      });
  }, []);

  // — the journey's IPC entry points —
  const startPreview = useCallback(
    (rawUrl: string) => {
      const url = rawUrl.trim();
      if (!url) return;
      previewInFlight.current = url;
      listingInFlight.current = null;
      dispatch({ type: "preview-started", url });
      previewWork(url)
        .then((card) => {
          if (previewInFlight.current !== url) return;
          dispatch({ type: "preview-resolved", url, card });
        })
        .catch((error: { code?: string }) => {
          if (previewInFlight.current !== url) return;
          const code = error.code ?? "network";
          // T 2.6's dual-form routing: the J1 preview refused with the
          // batch-scope code — the link parsed to a listing target
          // (author/collection/music page). The J2 probe is that link's
          // surface: the bar re-routes into the listing probe instead of
          // the inline refusal (single-work link → J1 preview card;
          // author/variant link → J2 author card).
          if (code === "deferred_target") {
            startListingProbe(url);
            return;
          }
          dispatch({ type: "preview-failed", url, code });
        });
    },
    [startListingProbe],
  );

  const startCollect = useCallback(
    (url: string, card: PreviewCard | null) => {
      // T 2.7 (review item 1): the card's title seeds the task row — the run
      // rows (the library page's strip and the task center) render it
      // instead of the raw url.
      const displayName = card?.title?.trim() || null;
      startSingleWork(url, state.options, displayName)
        .then((runId) => {
          dispatch({ type: "collect-started", runId, card });
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "collect-start-failed", code: error.code ?? "network" });
        });
    },
    [state.options],
  );

  // — the J2 create action (T 2.6, J2 step 4): create the task with the
  // frozen options snapshot and enqueue its first run; the toast + the
  // tasks link answer (IA-01: the page frees immediately). The variant
  // card's single listing is posts semantics — the create passes the
  // parse's own kind, whatever tab shape presented it.
  //
  // T 3.8 (J5 step 3): with the "scheduled incremental" switch on the same action
  // saves the **scheduled** task instead — the picker's resolved
  // trigger rides along, no run spawns here (the scheduler's first
  // fire is immediate), and the schedule-saved toast + the plan link
  // answer. The manual path is untouched when the switch is off.
  const startBatchCreate = useCallback(() => {
    if (state.bar.kind !== "author-card") return;
    const { url, probe, selectedMode, creating, schedule } = state.bar;
    if (selectedMode === null || creating) return;
    const mode = isVariantProbe(probe) ? "author_posts" : selectedMode;
    const title = probeTitle(probe, url);
    dispatch({ type: "create-submitted" });
    // T 2.7 (review item 1): the probe title seeds the task row — the task
    // center's run rows render it instead of the reference id.
    if (schedule !== null) {
      const trigger = pickerTrigger(schedule);
      if (trigger === null) {
        // The button already guards this; the state machine half keeps
        // the busy face from latching on an unsaveable value.
        dispatch({ type: "create-failed", code: "invalid_interval" });
        return;
      }
      createScheduledTask(url, mode, state.options, title, trigger.kind, trigger.secs)
        .then((taskId) => {
          dispatch({ type: "schedule-create-resolved", taskId, title });
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "create-failed", code: error.code ?? "network" });
        });
      return;
    }
    createListTask(url, mode, state.options, title)
      .then((start) => {
        dispatch({
          type: "create-resolved",
          taskId: start.task_id,
          runId: start.run_id,
          title,
        });
      })
      .catch((error: { code?: string }) => {
        dispatch({ type: "create-failed", code: error.code ?? "network" });
      });
  }, [state.bar, state.options]);

  // — the global paste entry (IA-02): Ctrl+V anywhere starts the
  // journey — no focus needed. A paste event carries its own clipboard
  // text (no clipboard polling — that is Phase 4's "do not").
  useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      const target = event.target as HTMLElement | null;
      const intoEditable =
        target?.isContentEditable === true ||
        target?.tagName === "INPUT" ||
        target?.tagName === "TEXTAREA";
      // A paste aimed at another editable field (the drawer's template
      // input) edits that field; everything else starts the journey.
      if (intoEditable && target?.dataset.journeyInput !== "true") return;
      const text = event.clipboardData?.getData("text")?.trim();
      if (!text) return;
      startPreview(text);
    };
    window.addEventListener("paste", onPaste);

    let cleanup: (() => void) | null = null;
    if (import.meta.env.DEV) {
      // Dev-only screenshot automation: Ctrl+Shift+P injects a fixture
      // video URL and triggers the preview flow (the L4 screenshot's
      // deterministic drive — keyboard simulation is unreliable for
      // WebView2's Chromium canvas; this shortcut is the deterministic
      // path). Inert without LUMICATCH_DEV_FIXTURES=1 (the fixture
      // adapter is not registered). The entire handler is DEV-gated so
      // Vite tree-shakes it — the fixture.local string never enters
      // the production bundle.
      const onDevInject = (event: KeyboardEvent) => {
        if (event.ctrlKey && event.shiftKey && (event.key === "P" || event.key === "p")) {
          event.preventDefault();
          startPreview("https://fixture.local/video/demo");
        }
      };
      window.addEventListener("keydown", onDevInject);
      cleanup = () => window.removeEventListener("keydown", onDevInject);
    }

    return () => {
      window.removeEventListener("paste", onPaste);
      if (cleanup) cleanup();
    };
  }, [startPreview]);

  // — dev-only auto-preview/collect: when the URL carries `?preview=<url>`
  // or `?collect=<url>`, the page auto-triggers the preview (and for
  // `collect`, the collect after preview resolves) — the L4 screenshot
  // automation's deterministic drive.
  //
  // A ref guard prevents React Strict Mode's mount→cleanup→remount
  // cycle from firing the flow twice (two `startSingleWork` calls →
  // two duplicate run rows in the progress screenshot). The guard
  // fires the effect exactly once per page load, then clears the URL
  // parameter so a future Strict Mode remount finds nothing to do.
  //
  // Hash routing: the query params live inside the hash fragment, so
  // the router's own useSearchParams (not window.location.search) is
  // the parsed source — the same pattern the focus param uses below.
  const [searchParams, setSearchParams] = useSearchParams();
  const devAutoFired = useRef(false);
  useEffect(() => {
    if (devAutoFired.current) return;
    const previewUrl = searchParams.get("preview");
    const collectUrl = searchParams.get("collect");
    if (!previewUrl && !collectUrl) return;
    devAutoFired.current = true;
    // Clear the query param so a Strict Mode remount or a manual
    // refresh does not re-trigger the flow.
    setSearchParams({}, { replace: true });
    if (previewUrl) {
      startPreview(previewUrl);
    } else if (collectUrl) {
      // Preview then collect: the preview resolves, the bar lands on
      // `previewed`, then startCollect fires with the card.
      previewWork(collectUrl)
        .then((card) => {
          dispatch({ type: "preview-resolved", url: collectUrl, card });
          startCollect(collectUrl, card);
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "preview-failed", url: collectUrl, code: error.code ?? "network" });
        });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [searchParams]);

  // — the smart-bar focus request (the tasks empty state's button,
  // feedback §3): the task center navigates here with `?focus=bar`
  // when its empty state's focus-the-smart-bar button fires; the mount
  // effect focuses the bar once and clears the param. The query lives
  // inside the hash (hash routing), so the router's own search
  // params — not window.location.search — are the parsed source.
  const focusFired = useRef(false);
  useEffect(() => {
    if (focusFired.current || searchParams.get("focus") !== "bar") return;
    focusFired.current = true;
    const input = document.querySelector<HTMLInputElement>("[data-journey-input]");
    input?.focus();
    setSearchParams({}, { replace: true });
  }, [searchParams, setSearchParams]);

  // — the mobile tabs' view parameter (Phase 6 T 6.1, D3 ruling):
  // the bottom tab bar navigates here with `?view=add` (the add tab —
  // the J1 paste surface) or `?view=search` (the search tab — the browse
  // search surface); the entry focus targets the named input. Unlike
  // `?focus=bar` (a one-shot cross-page instruction that clears
  // itself), the view parameter PERSISTS — the tab's active state
  // derives from it — so this effect re-arms per value, never clears
  // the URL, and changes nothing but the entry focus (the page is the
  // same route the desktop renders). The desktop never navigates with
  // a view parameter: zero desktop behavior change. The browse search
  // input may mount a beat after the page (its section loads
  // async), so the focus retries briefly until the input exists.
  const focusedView = useRef<string | null>(null);
  const viewParam = searchParams.get("view");
  useEffect(() => {
    if (viewParam !== "add" && viewParam !== "search") return;
    if (focusedView.current === viewParam) return;
    focusedView.current = viewParam;
    let cancelled = false;
    const selector =
      viewParam === "add" ? "[data-journey-input]" : "[data-browse-search]";
    void (async () => {
      for (let attempt = 0; attempt < 20 && !cancelled; attempt += 1) {
        const input = document.querySelector<HTMLInputElement>(selector);
        if (input) {
          input.focus();
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [viewParam]);

  // — the first-run empty state's direct action (T U.6 / UX-R1-13,
  // feedback §3 — the empty state's button goes straight at the
  // action): the empty library's paste button reaches the smart bar
  // itself — the default form focuses it; the sample form (the dev
  // fixture lane's link, answered by the debug-only IPC) fills the bar
  // through the reducer's own `text-set` event and focuses it, so
  // Enter finishes the J1 journey offline. Lifted callbacks rather
  // than extending the `?focus=bar` mechanism (which stays for the
  // cross-page entries): this button is same-page — the URL route
  // would hit the mount effect's once-guard on repeat clicks — and
  // the fill needs the reducer event anyway. Both forms focus the
  // same resident input.
  const focusSmartBar = useCallback(() => {
    document.querySelector<HTMLInputElement>("[data-journey-input]")?.focus();
  }, []);
  const fillSmartBar = useCallback(
    (url: string) => {
      dispatch({ type: "text-set", text: url });
      focusSmartBar();
    },
    [focusSmartBar],
  );

  // The history pick (T U.14, IA §3): the chosen URL fills the bar
  // through the reducer's own `text-set` event (the existing
  // controlled-input path) and the bar keeps its focus — the user's
  // next Enter previews it, so a re-paste stays the paste-then-Enter
  // journey. The non-empty text closes the dropdown through the
  // mirror effect above.
  const commitHistory = useCallback(
    (index: number) => {
      const url = historyCommitUrl(history, index);
      if (url === null) return;
      dispatch({ type: "text-set", text: url });
      focusSmartBar();
    },
    [history, focusSmartBar],
  );

  // — the progress feed: the run_progress domain event, plus the
  // retained runs on mount (a page reopened mid-download shows its rows).
  useEffect(() => {
    let disposed = false;
    const promise = onRunProgress((snapshot) => {
      dispatch({ type: "progress", snapshot });
    });
    listWorkRuns()
      .then((snapshots) => {
        if (disposed) return;
        for (const snapshot of snapshots) {
          dispatch({ type: "run-snapshot", snapshot });
        }
      })
      .catch((error: { code?: string }) => {
        if (!disposed) return;
        // Log the IPC rejection — the progress feed still works; the
        // retained-run display is best-effort (the empty state is fine).
        console.warn("[library-page] listWorkRuns failed", error);
      });
    return () => {
      disposed = true;
      void promise.then((unlisten) => unlisten());
    };
  }, []);

  // — the naming preview (J1 step 2b): the engine's read-only path
  // computation, debounced behind the template edits.
  const namingSample = useMemo<NamingSample | null>(() => {
    const card = state.bar.kind === "previewed" ? state.bar.card : null;
    if (!card) return null;
    return {
      platform: card.platform,
      work_id: card.work_id,
      title: card.title,
      author_nickname: card.author_nickname,
      author_id: card.author_id,
      published_at: card.published_at,
    };
  }, [state.bar]);

  useEffect(() => {
    if (!state.drawerOpen) return;
    const template = state.options.naming_template;
    const timer = window.setTimeout(() => {
      previewNaming(template, namingSample)
        .then((preview) => {
          if (state.options.naming_template !== template) return;
          dispatch({ type: "naming-resolved", preview, errorCode: null });
        })
        .catch((error: { code?: string }) => {
          if (state.options.naming_template !== template) return;
          dispatch({
            type: "naming-resolved",
            preview: null,
            errorCode: error.code ?? "network",
          });
        });
    }, NAMING_PREVIEW_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [state.drawerOpen, state.options.naming_template, namingSample]);

  // — the J2 advanced drawer's naming preview (T 2.6, J2 step 3): the
  // same engine computation over the drawer's own sample —
  // the author and mode layers are the target's own (the probe's real
  // values, the selected tab's mode directory); the work layer is a
  // representative sample (a listing's works are discovered during the
  // run — each lands under the previewed directory). The J1 drawer and
  // this one are never open together (the J2 states hide the bar's J1
  // options button), so the two effects never race.
  const batchNamingSample = useMemo<NamingSample | null>(() => {
    if (state.bar.kind !== "author-card" || !state.bar.drawerOpen) return null;
    const { probe, selectedMode } = state.bar;
    return {
      platform: probe.platform,
      work_id: "7123456789012345678",
      title: null,
      author_nickname: probe.author?.nickname?.trim() || probe.reference_id,
      author_id: probe.author?.author_id ?? probe.reference_id,
      published_at: null,
      mode: modeOfKind(selectedMode),
    };
  }, [state.bar]);

  useEffect(() => {
    if (batchNamingSample === null) return;
    const template = state.options.naming_template;
    const timer = window.setTimeout(() => {
      previewNaming(template, batchNamingSample)
        .then((preview) => {
          if (state.options.naming_template !== template) return;
          dispatch({ type: "naming-resolved", preview, errorCode: null });
        })
        .catch((error: { code?: string }) => {
          if (state.options.naming_template !== template) return;
          dispatch({
            type: "naming-resolved",
            preview: null,
            errorCode: error.code ?? "network",
          });
        });
    }, NAMING_PREVIEW_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [batchNamingSample, state.options.naming_template]);

  // — the smart bar's Enter (J1 step 2a: the ≤2-interaction success
  // judgment — paste + Enter): Enter on a previewed link collects with
  // the drawer's options; Enter on the J2 author card triggers the
  // create (the form's primary action — T 2.7's review item 6: never a
  // preview→deferred→probe re-walk for the same link); anything else
  // previews the input. The decision is the pure `enterAction`.
  const handleEnter = useCallback(() => {
    switch (enterAction(state, state.input)) {
      case "collect":
        if (state.bar.kind === "previewed") {
          startCollect(state.bar.url, state.bar.card);
        }
        return;
      case "create":
        startBatchCreate();
        return;
      case "reprobe":
        if (state.bar.kind === "listing-rejected") {
          startListingProbe(state.bar.url);
        }
        return;
      case "preview":
        startPreview(state.input.trim());
        return;
      case "none":
        return;
    }
  }, [state, startCollect, startPreview, startBatchCreate, startListingProbe]);

  const activeRows = state.runs.filter((run) => !isTerminalStatus(run.status));
  const failedRows = state.runs.filter((run) => run.status.phase === "failed");
  const detailsRun = state.runs.find((run) => run.run_id === detailsRunId) ?? null;

  return (
    <section className="flex h-full flex-col">
      {/* — the journey region (J1, M1-accepted, behavior unchanged) —
          smart bar + preview card + drawer + run rows; bounded above so
          the browse region keeps a working viewport (the drawer-open
          extreme scrolls in place). — */}
      <div className="flex max-h-[calc(100%-13rem)] shrink-0 flex-col gap-4 overflow-y-auto p-6 pb-2">
        {/* — the page head (M6 T6.5 A1): the library's face above the
            resident smart bar; the match count lives in the browse
            toolbar below. — */}
        <div className="flex items-baseline gap-3">
          <h1 className="text-xl font-semibold tracking-tight">{t("library.page_title")}</h1>
        </div>
        {/* — the resident smart bar (IA §1) — */}
        <div className="flex flex-col gap-2">
          <div className="flex gap-2">
            {/* The history dropdown hangs off the bar's input — the
                AppCombobox primitive's own shape (a relative container,
                the listbox absolutely below the input). */}
            <div className="relative flex-1" data-history-count={history.length} data-menu-open={historyMenu.open} data-menu-focused={historyMenu.focused}>
              <AppInput
                data-journey-input="true"
                role="combobox"
                aria-haspopup="listbox"
                aria-expanded={historyMenu.open}
                aria-controls={historyMenu.open ? historyListboxId : undefined}
                aria-activedescendant={
                  historyMenu.open && historyMenu.activeIndex >= 0
                    ? `${historyListboxId}-opt-${historyMenu.activeIndex}`
                    : undefined
                }
                value={state.input}
                placeholder={t("library.bar.placeholder")}
                aria-label={t("library.bar.placeholder")}
                onChange={(event) => dispatch({ type: "text-set", text: event.target.value })}
                onFocus={() => setHistoryMenu(historyFocused(state.input, history.length))}
                onBlur={() => setHistoryMenu(historyBlurred())}
                onKeyDown={(event) => {
                  // The history menu's table first (T U.14): a consumed
                  // key (arrows/Enter/Escape on an open menu) never
                  // reaches the journey's Enter handler; an unconsumed
                  // key keeps its native behavior.
                  const outcome = historyKeyDown(historyMenu, event.key, history.length);
                  if (outcome.state !== historyMenu || outcome.effect !== null) {
                    event.preventDefault();
                  }
                  if (outcome.state !== historyMenu) setHistoryMenu(outcome.state);
                  if (outcome.effect !== null) {
                    if (outcome.effect.type === "commit") commitHistory(outcome.effect.index);
                    return;
                  }
                  if (event.key === "Enter") {
                    event.preventDefault();
                    handleEnter();
                  }
                }}
                className="w-full"
              />
              {/* The history dropdown (IA §3): renders only while the
                  machine is open — focused + empty bar + non-empty
                  history (zero history never expands). */}
              {historyMenu.open && history.length > 0 ? (
                <SmartBarHistory
                  history={history}
                  activeIndex={historyMenu.activeIndex}
                  listboxId={historyListboxId}
                  ariaLabel={t("library.bar.history_label")}
                  onCommit={commitHistory}
                  onActiveChange={(index) => setHistoryMenu(historyActiveSet(historyMenu, index))}
                />
              ) : null}
            </div>
            {/* The J1 options button hides while the J2 form is up: the
                author card owns the options (its own advanced drawer,
                J2 step 3) — never two drawers under one bar. */}
            {state.bar.kind !== "listing-probing" && state.bar.kind !== "author-card" ? (
              <AppButton
                variant="outline"
                onClick={() => dispatch({ type: "drawer-toggled" })}
                aria-expanded={state.drawerOpen}
              >
                {t("library.bar.options")}
              </AppButton>
            ) : null}
          </div>

          {/* — the inline feedback area (E1 inline, never a dialog) — */}
          {state.bar.kind === "previewing" || state.bar.kind === "listing-probing" ? (
            <p className="text-muted-foreground flex items-center gap-1.5 text-sm">
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
              {t("library.bar.previewing")}
            </p>
          ) : null}
          {state.bar.kind === "rejected" || state.bar.kind === "listing-rejected" ? (
            <p className="text-destructive text-sm" role="alert">
              {t(errorKey(state.bar.code))}
            </p>
          ) : null}

          {/* — the preview card (J1 step 1), inline below the bar — */}
          {state.bar.kind === "previewed" || state.bar.kind === "blocked" ? (
            <PreviewCardView
              card={state.bar.kind === "previewed" ? state.bar.card : null}
              blocked={state.bar.kind === "blocked"}
              url={state.bar.url}
              onCollect={() => {
                if (state.bar.kind === "previewed") {
                  startCollect(state.bar.url, state.bar.card);
                }
              }}
            />
          ) : null}

          {/* — the J2 author/variant card (T 2.6): the smart bar's
              second form, inline below the bar like the preview card — */}
          {state.bar.kind === "author-card" ? (
            <BatchCreateCard
              bar={state.bar}
              options={state.options}
              namingPreview={state.namingPreview}
              namingError={state.namingError}
              onSelectMode={(kind) => dispatch({ type: "mode-selected", kind })}
              onToggleDrawer={() => dispatch({ type: "batch-drawer-toggled" })}
              onOptionsChange={(options) => dispatch({ type: "options-changed", options })}
              onToggleSchedule={() => dispatch({ type: "schedule-toggled" })}
              onScheduleModeSelect={(mode) => dispatch({ type: "schedule-mode-selected", mode })}
              onSchedulePresetSelect={(secs) =>
                dispatch({ type: "schedule-preset-selected", secs })
              }
              onScheduleCustomInput={(value) => dispatch({ type: "schedule-custom-input", value })}
              onCreate={startBatchCreate}
            />
          ) : null}

          {/* — the config drawer (J1 step 2b) — */}
          {state.drawerOpen ? <OptionsDrawer state={state} dispatch={dispatch} /> : null}
        </div>

        {/* — the in-progress entries (the preview cards this page turned
            into runs; the tasks page owns the full history) — */}
        {activeRows.length > 0 || failedRows.length > 0 ? (
          <div className="flex flex-col gap-2">
            {activeRows.map((run) => (
              <RunRow key={run.run_id} run={run} />
            ))}
            {failedRows.map((run) => (
              <FailedRow key={run.run_id} run={run} onRetry={() => startPreview(run.url)} />
            ))}
          </div>
        ) : null}
      </div>

      {/* — the browse region (T 2.8, FR-LB-04/05): the persisted
          library (filters + search + the dual view + the windowed
          grid + the library_entry_created auto-refresh); default
          order: most-recent-first (newest registration first). — */}
      <div className="flex min-h-0 flex-1 flex-col gap-2 px-6 pb-6">
        <h2 className="text-sm font-semibold tracking-wide">{t("library.recent")}</h2>
        <LibraryBrowser onSmartBarFocus={focusSmartBar} onSmartBarFill={fillSmartBar} />
      </div>

      {/* — the completion toasts (J1 step 3), the task-created toasts
          (J2 step 4), and the schedule-saved toasts (J5 step 3), corner
          stack — */}
      <div className="pointer-events-none fixed right-4 bottom-4 z-50 flex flex-col gap-2">
        {state.toasts.map((toast) =>
          toast.kind === "task-created" ? (
            // J2 step 4 (IA-01): the toast frees the page — the link
            // jumps to the task center (T 2.7's surface; this task
            // links the existing route).
            <AppToast
              key={toast.toast_id}
              message={t("library.batch.toast_created", { title: toast.title })}
              actions={[
                {
                  label: t("library.batch.view_tasks"),
                  onClick: () => navigate("/tasks"),
                },
              ]}
              onDismiss={() => dispatch({ type: "toast-dismissed", toastId: toast.toast_id })}
            />
          ) : toast.kind === "schedule-created" ? (
            // J5 step 3 (IA-01): the scheduled task is saved and the
            // scheduler's immediate first fire starts the run — the
            // link jumps to the plan page (T 3.8's surface), where the
            // new row carries name/target/mode/next-run/toggle.
            <AppToast
              key={toast.toast_id}
              message={t("library.batch.toast_scheduled", { title: toast.title })}
              actions={[
                {
                  label: t("library.batch.view_schedules"),
                  onClick: () => navigate("/schedules"),
                },
              ]}
              onDismiss={() => dispatch({ type: "toast-dismissed", toastId: toast.toast_id })}
            />
          ) : (
            <AppToast
              key={toast.toast_id}
              message={t("library.toast.collected", { title: toast.title })}
              actions={[
                ...(toast.dir
                  ? [
                      {
                        label: t("library.toast.open_folder"),
                        onClick: () => {
                          void revealPath(toast.dir ?? "");
                        },
                      },
                    ]
                  : []),
                {
                  label: t("library.toast.view_details"),
                  onClick: () => {
                    if (toast.run_id !== null) setDetailsRunId(toast.run_id);
                  },
                },
              ]}
              onDismiss={() => dispatch({ type: "toast-dismissed", toastId: toast.toast_id })}
            />
          ),
        )}
      </div>

      {/* — the details view (view details, M1: the entry summary) — */}
      <DetailsDialog run={detailsRun} onClose={() => setDetailsRunId(null)} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// The preview card
// ---------------------------------------------------------------------------

/** The preview card (J1 step 1 + E2): cover, title, author, type badge. */
function PreviewCardView({
  card,
  blocked,
  url,
  onCollect,
}: {
  card: PreviewCard | null;
  /** J1-E2: the degraded paid/DRM card — annotated, button disabled. */
  blocked: boolean;
  url: string;
  onCollect: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="bg-card text-card-foreground shadow-elevation-1 flex items-start gap-3 rounded-lg border p-3">
      {card?.cover_url ? (
        <img
          src={card.cover_url}
          alt=""
          className="bg-secondary h-20 w-20 shrink-0 rounded-md object-cover"
          loading="lazy"
        />
      ) : (
        <div className="bg-secondary h-20 w-20 shrink-0 rounded-md" aria-hidden="true" />
      )}
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <div className="flex items-center gap-2">
          <AppBadge>{card ? t(typeKey(card.work_type)) : t("library.type.video")}</AppBadge>
          {blocked ? (
            <span className="text-destructive text-xs font-medium">
              {t("library.preview.paid_note")}
            </span>
          ) : null}
        </div>
        <p className="truncate text-sm font-medium">{card?.title?.trim() || url}</p>
        <p className="text-muted-foreground truncate text-xs">{card ? card.author_nickname : ""}</p>
        <div className="mt-1">
          <AppButton size="sm" disabled={blocked} onClick={onCollect}>
            {t("library.preview.collect")}
          </AppButton>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The config drawer
// ---------------------------------------------------------------------------

/** The config drawer (J1 step 2b): switches, quality, naming template,
 * the engine-computed path preview — edits are the session's snapshot
 * the next collect freezes. */
function OptionsDrawer({
  state,
  dispatch,
}: {
  state: JourneyState;
  dispatch: Dispatch<JourneyEvent>;
}) {
  const { t } = useTranslation();
  const switches = state.options.switches;
  const qualityOptions: AppSelectOption[] = QUALITY_VALUES.map((value) => ({
    value,
    label: value === "highest" ? t("library.drawer.quality_highest") : value,
  }));
  const setSwitch = (key: keyof typeof switches, value: boolean) => {
    dispatch({
      type: "options-changed",
      options: { ...state.options, switches: { ...switches, [key]: value } },
    });
  };

  const filePreview = state.namingPreview
    ? [
        switches.video ? `${state.namingPreview.work_base}.mp4` : null,
        switches.cover ? `${state.namingPreview.work_base}_cover.jpg` : null,
        switches.music ? `${state.namingPreview.work_base}_music.mp3` : null,
        switches.avatar ? `${state.namingPreview.work_base}_avatar.jpg` : null,
        switches.metadata_json ? `${state.namingPreview.work_base}_data.json` : null,
      ].filter((name): name is string => name !== null)
    : [];

  return (
    <div className="bg-card text-card-foreground flex flex-col gap-4 rounded-lg border p-4">
      <div className="flex flex-col gap-2">
        {SWITCH_ROWS.map((row) => (
          <label key={row.key} className="flex items-center justify-between gap-4 text-sm">
            <span>{t(row.labelKey)}</span>
            <AppSwitch
              checked={switches[row.key]}
              onCheckedChange={(checked) => setSwitch(row.key, checked)}
            />
          </label>
        ))}
      </div>
      <label className="flex flex-col gap-1.5 text-sm">
        <span>{t("library.drawer.quality")}</span>
        <AppSelect
          options={qualityOptions}
          value={state.options.quality}
          onChange={(event) => {
            dispatch({
              type: "options-changed",
              options: { ...state.options, quality: event.target.value },
            });
          }}
          className="w-48"
        />
      </label>
      <label className="flex flex-col gap-1.5 text-sm">
        <span>{t("library.drawer.template")}</span>
        <AppInput
          value={state.options.naming_template}
          aria-label={t("library.drawer.template")}
          invalid={state.namingError === "invalid_naming_template"}
          onChange={(event) => {
            dispatch({
              type: "options-changed",
              options: { ...state.options, naming_template: event.target.value },
            });
          }}
        />
      </label>
      <div className="flex flex-col gap-1 text-xs">
        <span className="text-muted-foreground">{t("library.drawer.naming_preview")}</span>
        {state.namingError === "invalid_naming_template" ? (
          <span className="text-destructive" role="alert">
            {t("errors.invalid_naming_template")}
          </span>
        ) : state.namingPreview ? (
          <>
            <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono whitespace-nowrap text-ellipsis">
              {state.namingPreview.relative_path}
            </code>
            {filePreview.length > 0 ? (
              <span className="text-muted-foreground">{filePreview.join(" · ")}</span>
            ) : null}
          </>
        ) : null}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The in-progress entries
// ---------------------------------------------------------------------------

/** One in-progress run row: the byte progress bar + counts (FB 1.1). */
function RunRow({ run }: { run: RunView }) {
  const { t } = useTranslation();
  const status = run.status;
  const fraction = progressFraction(status);
  return (
    <div className="bg-card text-card-foreground flex flex-col gap-2 rounded-lg border p-3">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate text-sm font-medium">{runDisplayName(run)}</p>
        <AppBadge tone="muted">
          {status.phase === "downloading"
            ? t("library.run.phase_downloading", { index: status.index, count: status.count })
            : status.phase in PHASE_KEYS
              ? t(PHASE_KEYS[status.phase as keyof typeof PHASE_KEYS])
              : ""}
        </AppBadge>
      </div>
      <AppProgress value={fraction} />
      {status.phase === "downloading" ? (
        <p className="text-muted-foreground text-xs">
          {status.total !== null
            ? `${formatBytes(status.downloaded)} / ${formatBytes(status.total)}`
            : formatBytes(status.downloaded)}
        </p>
      ) : null}
    </div>
  );
}

/** One failed run row: the red reason inline + the retry entry. */
function FailedRow({ run, onRetry }: { run: RunView; onRetry: () => void }) {
  const { t } = useTranslation();
  const code = run.status.phase === "failed" ? run.status.code : "network";
  return (
    <div className="border-destructive/40 bg-card text-card-foreground flex flex-col gap-2 rounded-lg border p-3">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate text-sm font-medium">{runDisplayName(run)}</p>
        <AppBadge tone="danger">{t("library.run.failed")}</AppBadge>
      </div>
      <p className="text-destructive text-xs" role="alert">
        {t(errorKey(code))}
      </p>
      <div>
        <AppButton variant="outline" size="sm" onClick={onRetry}>
          {t("library.run.retry")}
        </AppButton>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The details dialog (view details, M1: the summary)
// ---------------------------------------------------------------------------

function DetailsDialog({ run, onClose }: { run: RunView | null; onClose: () => void }) {
  const { t } = useTranslation();
  if (!run || run.status.phase !== "done") return null;
  const status = run.status;
  const card = run.card;
  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent>
        <AppDialogHeader>
          <AppDialogTitle>{runDisplayName(run)}</AppDialogTitle>
          <AppDialogDescription>
            {card ? `${card.author_nickname} · ${t(typeKey(card.work_type))}` : run.url}
          </AppDialogDescription>
        </AppDialogHeader>
        <div className="flex flex-col gap-3 text-sm">
          <div className="flex items-center gap-2">
            {run.outcome ? (
              <AppBadge tone="muted">{t(registerKey(run.outcome.register))}</AppBadge>
            ) : null}
            {run.outcome?.actual_quality ? (
              <AppBadge tone="muted">{run.outcome.actual_quality}</AppBadge>
            ) : null}
            {run.outcome?.watermarked ? (
              <AppBadge tone="muted">{t("library.details.watermarked")}</AppBadge>
            ) : null}
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-muted-foreground text-xs">{t("library.details.files")}</span>
            {status.files.map((file) => (
              <div key={file.path} className="flex items-center justify-between gap-3 text-xs">
                <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono whitespace-nowrap text-ellipsis">
                  {file.path}
                </code>
                <span className="text-muted-foreground shrink-0">{formatBytes(file.size)}</span>
              </div>
            ))}
          </div>
        </div>
        <AppDialogFooter>
          <AppButton variant="outline" onClick={onClose}>
            {t("actions.close")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
