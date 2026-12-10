/**
 * The J1 + J2 journey state machine (T 1.9 / T 2.6, L3-testable core):
 * the pure reducer behind the library page — the smart bar, the J1
 * preview card, the J2 author card, the config drawers, the
 * in-progress runs, and the completion toasts.
 *
 * Extracted from the page on purpose (the phase's test strategy): the
 * journey's state transitions are pure functions of events, so the
 * paste-sample → UI-state scenarios run headless in vitest
 * (`src/lib/journey-state.test.ts` — J1;
 * `src/lib/journey-state-batch.test.ts` — J2) while the page stays a
 * thin event-wiring shell. The reducer owns no I/O: the page performs
 * the IPC and dispatches the results as events.
 *
 * The J1 state machine mirrors J1 step for step (unchanged by T 2.6):
 *
 * - step 1 paste → `previewing` → `previewed` (card) / `rejected` (J1-E1
 *   inline hint) / `blocked` (J1-E2 paid, disabled button);
 * - step 2a Enter → `collect-started`: the card converts into a run row,
 *   and the bar collapses (the smart bar folds away);
 * - step 2b the drawer edits the session options; the naming preview rides
 *   along;
 * - step 3 `progress` events land byte progress on the run row; the
 *   terminal `done` creates the completion toast (collected · open folder /
 *   view details), `failed` renders the inline reason + retry.
 *
 * T 2.6 grows the smart bar's second form (the J2 batch journey, the
 * two-target duality the smart bar itself owns — a single-work link
 * grows the J1 preview card; an author/variant link grows the J2 author
 * card): when the page's J1 preview refuses a link
 * with the batch-scope `deferred_target` code, it re-routes into the
 * listing probe — `listing-probing` → `author-card` (probe + selected
 * mode + the advanced drawer) / `listing-rejected` (probe failure,
 * inline) — and the create action resolves into the task-created toast
 * plus a seeded run row (the bar collapses; IA-01: long operations
 * leave). The
 * J1 kinds and events are untouched — the two forms never read each
 * other's state.
 *
 * T U.15 (A1) seeds the session options from the persisted global
 * download defaults: the J1/J2/J5 flows freeze `state.options` into every
 * task they create, so the page reads the `download.*` rows on mount and
 * dispatches `defaults-loaded`. The seed lands only while the session is
 * untouched (`optionsTouched`) — a drawer edit is the user's own choice
 * and is never overwritten by a late answer. The flows that pass `null`
 * (J3/J7) sample the same rows engine-side and are not part of this state.
 */

import type {
  DownloadOptions,
  ListingProbe,
  NamingPreview,
  PreviewCard,
  WorkOutcome,
  WorkRunSnapshot,
  WorkStatus,
} from "@/lib/acquisition";
import {
  initialPickerState,
  schedulePickerReducer,
  type SchedulePickerState,
} from "@/lib/schedule-picker";

// ---------------------------------------------------------------------------
// The bar and its two card forms
// ---------------------------------------------------------------------------

/** The smart bar's journey state (J1 step 1 + E1/E2; T 2.6 adds the J2 kinds). */
export type SmartBarState =
  /** Empty input, nothing in flight. */
  | { kind: "idle" }
  /** A preview is in flight for `url` (resolution <=1s — spinner, no copy). */
  | { kind: "previewing"; url: string }
  /** The preview card is up: collect is enabled. */
  | { kind: "previewed"; url: string; card: PreviewCard }
  /** Paid/DRM (J1-E2): the degraded card is up, collect is disabled. */
  | { kind: "blocked"; url: string; code: string }
  /** The paste was refused (J1-E1 and siblings): inline copy, no card. */
  | { kind: "rejected"; url: string; code: string }
  /** The listing probe is in flight for `url` (J2 step 1 — spinner). */
  | { kind: "listing-probing"; url: string }
  /**
   * The J2 author/variant card is up (J2 steps 1–2): the probe's
   * answer, the selected mode tab, the advanced drawer's open state,
   * and the create action's in-flight/failure facts.
   */
  | {
      kind: "author-card";
      url: string;
      probe: ListingProbe;
      /** The selected mode's stable code; `null` when no mode is selectable. */
      selectedMode: string | null;
      /** Whether the advanced options drawer (step 3) is expanded. */
      drawerOpen: boolean;
      /** The create action is in flight (FB-03 busy — repeat submits disabled). */
      creating: boolean;
      /** The create action's failure code, inline (never a dialog). */
      createError: string | null;
      /**
       * The "scheduled incremental" schedule picker (J5 steps 1–2, T 3.8): `null`
       * while the switch is off (the J2 card's manual create stands,
       * never regressed); the picker's state while on — the create action then
       * saves the scheduled task (the switch flips the action's
       * meaning, the two entries never both fire).
       */
      schedule: SchedulePickerState | null;
    }
  /** The listing probe was refused (J2 probe failure): inline copy, no card. */
  | { kind: "listing-rejected"; url: string; code: string };

// ---------------------------------------------------------------------------
// Runs and toasts
// ---------------------------------------------------------------------------

/** One run row: the snapshot plus the preview card it started from. */
export interface RunView {
  run_id: number;
  url: string;
  /**
   * The run's display name (T 2.7, review item 1): the seeded title the
   * progress surfaces render before the url fallback — set by the J2
   * create (the probe's title) and by snapshots that carry one.
   */
  display_name: string | null;
  status: WorkStatus;
  /** The run's outcome facts, once terminal. */
  outcome: WorkOutcome | null;
  /** The card the run started from (the display name's source). */
  card: PreviewCard | null;
  /**
   * Whether the run is a batch (J2 listing) run — set when the J2
   * create seeds the row, and derived from a snapshot's parsed kind
   * when a row arrives through events (a page remount mid-run). The
   * J1 completion toast converges on it (T 2.7, review item 3): a batch run's
   * terminal lands no collected toast — the task center is the batch
   * journey's completion surface (system notifications are Phase 4).
   */
  batch: boolean;
}

/** Which journey a toast reports (the page picks its copy and actions). */
export type ToastKind =
  /** J1 step 3: collected · open folder / view details. */
  | "collected"
  /** J2 step 4: task created · view tasks (IA-01's task-center link). */
  | "task-created"
  /** J5 step 3: schedule saved · view schedules (IA-01's plan-page link). */
  | "schedule-created";

/** One completion toast (J1 step 3), task-created toast (J2 step 4), or
 * schedule-saved toast (J5 step 3). */
export interface ToastView {
  toast_id: string;
  /** The run the toast reports, when it has one (the J1/J2 toasts); a
   * schedule-saved toast has no run yet — the scheduler's immediate
   * first fire starts one after the fact (task-model §4's 2026-12
   * read), the plan page shows it. */
  run_id: number | null;
  /** The display name (the card's title, or the url). */
  title: string;
  /** The work directory's root-relative path (the open-folder target). */
  dir: string | null;
  /** Which journey the toast reports; the actions render from it. */
  kind: ToastKind;
}

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The library page's journey state. */
export interface JourneyState {
  /** The smart bar's controlled text. */
  input: string;
  /** The bar's preview state machine. */
  bar: SmartBarState;
  /** The session options the drawer edits (J1 step 2b). */
  options: DownloadOptions;
  /**
   * Whether the user edited the session options this mount (any
   * `options-changed`). Set once, never cleared: the session keeps the
   * user's choices across collects, and a late `defaults-loaded` answer
   * must not overwrite them (T U.15).
   */
  optionsTouched: boolean;
  /** Whether the config drawer is open. */
  drawerOpen: boolean;
  /** The drawer's naming preview (the engine's read-only computation). */
  namingPreview: NamingPreview | null;
  /** The naming preview's failure code, when the template is rejected. */
  namingError: string | null;
  /** Every known run, newest last (append-ordered by run id). */
  runs: RunView[];
  /** The active completion toasts. */
  toasts: ToastView[];
}

/** The initial state: empty bar, default options, drawer closed. */
export function initialJourneyState(options: DownloadOptions): JourneyState {
  return {
    input: "",
    bar: { kind: "idle" },
    options,
    optionsTouched: false,
    drawerOpen: false,
    namingPreview: null,
    namingError: null,
    runs: [],
    toasts: [],
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One journey event — everything the page dispatches. */
export type JourneyEvent =
  /** The bar's text changed (typing/paste landed in the input). */
  | { type: "text-set"; text: string }
  /** A link was submitted for preview (paste, Enter on unknown input, retry). */
  | { type: "preview-started"; url: string }
  /** The preview resolved (the engine's answer for the in-flight url). */
  | { type: "preview-resolved"; url: string; card: PreviewCard }
  /** The preview was refused (E1/E2/deferred/… — the stable code). */
  | { type: "preview-failed"; url: string; code: string }
  /** The J1 preview refused with the batch-scope code: the listing probe starts (J2 step 1). */
  | { type: "listing-probe-started"; url: string }
  /** The listing probe resolved (the author/variant card's data). */
  | { type: "listing-probe-resolved"; url: string; probe: ListingProbe }
  /** The listing probe was refused (the stable code). */
  | { type: "listing-probe-failed"; url: string; code: string }
  /** A mode tab was selected (J2 step 2 — a refused tab never selects). */
  | { type: "mode-selected"; kind: string }
  /** The J2 advanced options drawer opened/closed (J2 step 3). */
  | { type: "batch-drawer-toggled" }
  /** The create action was submitted (J2 step 4 — the busy state begins). */
  | { type: "create-submitted" }
  /** The create resolved: task + run created, the run executing. */
  | { type: "create-resolved"; taskId: number; runId: number; title: string }
  /** The create action failed (no task was created — inline reason). */
  | { type: "create-failed"; code: string }
  /** The J2 card's "scheduled incremental" switch toggled (J5 step 1: checking it expands the schedule area). */
  | { type: "schedule-toggled" }
  /** A schedule mode card was clicked (J5 steps 1–2: fixed interval / idle hours). */
  | { type: "schedule-mode-selected"; mode: "interval" | "idle" }
  /** A schedule preset card was clicked (J5 step 2: the single-select presets). */
  | { type: "schedule-preset-selected"; secs: number }
  /** The schedule custom input changed (TSK-01's UI floor validates on save). */
  | { type: "schedule-custom-input"; value: string }
  /** The scheduled save resolved (J5 step 3): the task exists, the
   * scheduler fires the first run immediately after — the bar
   * collapses and the schedule-saved toast appears. */
  | { type: "schedule-create-resolved"; taskId: number; title: string }
  /** The drawer opened/closed. */
  | { type: "drawer-toggled" }
  /** The drawer's options changed (switches/quality/template). */
  | { type: "options-changed"; options: DownloadOptions }
  /**
   * The persisted global download defaults were read (T U.15): they seed
   * the session options — unless the user already edited them this mount.
   */
  | { type: "defaults-loaded"; options: DownloadOptions }
  /** The naming preview resolved (or `null` when it failed). */
  | { type: "naming-resolved"; preview: NamingPreview | null; errorCode: string | null }
  /** The collect started (Enter on a previewed card): `run` begins. */
  | { type: "collect-started"; runId: number; card: PreviewCard | null }
  /** The collect start itself failed (no run was created). */
  | { type: "collect-start-failed"; code: string }
  /** A run's progress snapshot arrived (`run_progress`). */
  | { type: "progress"; snapshot: WorkRunSnapshot }
  /** An initial run snapshot arrived (`list_work_runs`). */
  | { type: "run-snapshot"; snapshot: WorkRunSnapshot }
  /** A toast was dismissed. */
  | { type: "toast-dismissed"; toastId: string }
  /** The bar collapsed back to idle (a fresh paste clears the journey). */
  | { type: "bar-reset" };

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/**
 * Applies one event to the journey state (pure — returns the next
 * state, never mutates).
 */
export function journeyReducer(state: JourneyState, event: JourneyEvent): JourneyState {
  switch (event.type) {
    case "text-set":
      return { ...state, input: event.text };

    case "preview-started":
      return {
        ...state,
        input: event.url,
        bar: { kind: "previewing", url: event.url },
      };

    case "preview-resolved": {
      // Stale-answer guard: only the in-flight url's answer applies.
      if (state.bar.kind !== "previewing" || state.bar.url !== event.url) return state;
      return {
        ...state,
        bar: { kind: "previewed", url: event.url, card: event.card },
      };
    }

    case "preview-failed": {
      if (state.bar.kind !== "previewing" || state.bar.url !== event.url) return state;
      // J1-E2's degraded card (annotated + disabled) vs the inline
      // refusal (J1-E1, deferred, network, …): the code decides.
      const kind = isBlockedCode(event.code) ? "blocked" : "rejected";
      return {
        ...state,
        bar: { kind, url: event.url, code: event.code },
      };
    }

    // — the J2 batch form (T 2.6): the probe, the card, the create —
    case "listing-probe-started":
      return {
        ...state,
        input: event.url,
        // Entering the J2 form collapses the J1 drawer (the card owns
        // the options through its own advanced drawer — never two
        // drawers under one bar).
        drawerOpen: false,
        bar: { kind: "listing-probing", url: event.url },
      };

    case "listing-probe-resolved": {
      // Stale-answer guard: only the in-flight url's answer applies.
      if (state.bar.kind !== "listing-probing" || state.bar.url !== event.url) return state;
      return {
        ...state,
        bar: {
          kind: "author-card",
          url: event.url,
          probe: event.probe,
          selectedMode: firstSelectableMode(event.probe),
          drawerOpen: false,
          creating: false,
          createError: null,
          schedule: null,
        },
      };
    }

    case "listing-probe-failed": {
      if (state.bar.kind !== "listing-probing" || state.bar.url !== event.url) return state;
      return {
        ...state,
        bar: { kind: "listing-rejected", url: event.url, code: event.code },
      };
    }

    case "mode-selected": {
      if (state.bar.kind !== "author-card") return state;
      // A refused (or absent) mode never selects — the tab's disabled
      // state is the UI half of the guard, this is the state half.
      const mode = state.bar.probe.modes.find((mode) => mode.kind === event.kind);
      if (!mode || mode.refusal !== null) return state;
      if (state.bar.selectedMode === event.kind) return state;
      return { ...state, bar: { ...state.bar, selectedMode: event.kind } };
    }

    case "batch-drawer-toggled": {
      if (state.bar.kind !== "author-card") return state;
      return { ...state, bar: { ...state.bar, drawerOpen: !state.bar.drawerOpen } };
    }

    case "create-submitted": {
      if (state.bar.kind !== "author-card" || state.bar.creating) return state;
      return { ...state, bar: { ...state.bar, creating: true, createError: null } };
    }

    case "create-resolved": {
      if (state.bar.kind !== "author-card" || !state.bar.creating) return state;
      // J2 step 4 (IA-01: a long operation leaves the page): the task + run exist, the run is
      // executing — the bar collapses to idle, the task-created toast
      // appears with the tasks link, and the run seeds the
      // in-progress rows like the J1 collect does (the hub's progress
      // events take it from here).
      const toast: ToastView = {
        toast_id: `task-${event.taskId}`,
        run_id: event.runId,
        title: event.title,
        dir: null,
        kind: "task-created",
      };
      const runs = state.runs.some((run) => run.run_id === event.runId)
        ? state.runs
        : [
            ...state.runs,
            {
              run_id: event.runId,
              url: state.bar.url,
              // review item 1: the probe title seeds the run row's display name.
              display_name: event.title,
              status: { phase: "pending" } as WorkStatus,
              outcome: null,
              card: null,
              // review item 3: a batch run — no J1 completion toast on terminal.
              batch: true,
            },
          ];
      return {
        ...state,
        input: "",
        bar: { kind: "idle" },
        drawerOpen: false,
        runs,
        toasts: [...state.toasts, toast],
      };
    }

    case "create-failed": {
      if (state.bar.kind !== "author-card") return state;
      // The create failed (no task was created): the card stays with
      // the inline reason — the busy state clears, retry is enabled.
      return { ...state, bar: { ...state.bar, creating: false, createError: event.code } };
    }

    // — the J5 schedule picker (T 3.8): the scheduled-incremental switch and the
    //    mode/preset/custom events delegate to the picker's own pure
    //    reducer (one form, the edit dialog the other mount) —
    case "schedule-toggled": {
      if (state.bar.kind !== "author-card") return state;
      return {
        ...state,
        bar: {
          ...state.bar,
          // On: the picker's initial state (the interval card with its
          // default preset); off: the manual create stands (never regressed).
          schedule: state.bar.schedule === null ? initialPickerState() : null,
        },
      };
    }

    case "schedule-mode-selected": {
      if (state.bar.kind !== "author-card" || state.bar.schedule === null) return state;
      return {
        ...state,
        bar: {
          ...state.bar,
          schedule: schedulePickerReducer(state.bar.schedule, {
            type: "mode-selected",
            mode: event.mode,
          }),
        },
      };
    }

    case "schedule-preset-selected": {
      if (state.bar.kind !== "author-card" || state.bar.schedule === null) return state;
      return {
        ...state,
        bar: {
          ...state.bar,
          schedule: schedulePickerReducer(state.bar.schedule, {
            type: "preset-selected",
            secs: event.secs,
          }),
        },
      };
    }

    case "schedule-custom-input": {
      if (state.bar.kind !== "author-card" || state.bar.schedule === null) return state;
      return {
        ...state,
        bar: {
          ...state.bar,
          schedule: schedulePickerReducer(state.bar.schedule, {
            type: "custom-input",
            value: event.value,
          }),
        },
      };
    }

    case "schedule-create-resolved": {
      if (state.bar.kind !== "author-card" || !state.bar.creating) return state;
      // J5 step 3 (IA-01: the save frees the page): the scheduled task
      // exists; the scheduler's first fire is immediate (task-model
      // §4's 2026-12 read — a scheduled task with no run yet is due on its first evaluation), so the
      // first run follows without this page's help. The bar collapses, the
      // schedule-saved toast appears with the plan link.
      const toast: ToastView = {
        toast_id: `schedule-${event.taskId}`,
        run_id: null,
        title: event.title,
        dir: null,
        kind: "schedule-created",
      };
      return {
        ...state,
        input: "",
        bar: { kind: "idle" },
        drawerOpen: false,
        runs: state.runs,
        toasts: [...state.toasts, toast],
      };
    }

    case "drawer-toggled":
      return { ...state, drawerOpen: !state.drawerOpen };

    case "options-changed":
      // The first edit makes the session options the user's own: a
      // late-arriving defaults seed (next case) must never overwrite a
      // choice already made.
      return { ...state, options: event.options, optionsTouched: true };

    case "defaults-loaded":
      // T U.15 (A1): the persisted defaults seed an untouched session so
      // the J1/J2/J5 flows freeze what the settings page saved. An edited
      // session keeps its own options; the per-task listing filters are
      // drawer settings, never part of the global defaults.
      if (state.optionsTouched) return state;
      return { ...state, options: { ...event.options, listing: state.options.listing } };

    case "naming-resolved":
      return {
        ...state,
        namingPreview: event.preview,
        namingError: event.errorCode,
      };

    case "collect-started": {
      // J1 step 2a: the preview card converts into a run row and the
      // bar collapses (the smart bar folds away) — the page may be left freely.
      const url = state.bar.kind === "idle" ? state.input : state.bar.url;
      if (!state.runs.some((run) => run.run_id === event.runId)) {
        state = {
          ...state,
          runs: [
            ...state.runs,
            {
              run_id: event.runId,
              url,
              display_name: event.card?.title?.trim() || null,
              status: { phase: "pending" },
              outcome: null,
              card: event.card,
              batch: false,
            },
          ],
        };
      }
      return {
        ...state,
        input: "",
        bar: { kind: "idle" },
        drawerOpen: false,
      };
    }

    case "collect-start-failed":
      // The start itself failed (no run was created): the bar keeps the
      // paste and shows the refusal inline — nothing to collapse into.
      return {
        ...state,
        bar: {
          kind: "rejected",
          url: state.bar.kind === "idle" ? state.input : state.bar.url,
          code: event.code,
        },
      };

    case "progress":
    case "run-snapshot": {
      const { snapshot } = event;
      const existing = state.runs.find((run) => run.run_id === snapshot.run_id);
      if (!existing) {
        return {
          ...state,
          runs: [...state.runs, toRunView(snapshot)],
        };
      }
      // Terminal transitions create the toast exactly once.
      return applySnapshot(state, snapshot, existing);
    }

    case "toast-dismissed":
      return { ...state, toasts: state.toasts.filter((toast) => toast.toast_id !== event.toastId) };

    case "bar-reset":
      return { ...state, input: "", bar: { kind: "idle" } };

    default: {
      // Exhaustiveness guard: a new event type must extend the reducer.
      const never: never = event;
      return never;
    }
  }
}

// ---------------------------------------------------------------------------
// Snapshot application
// ---------------------------------------------------------------------------

/** The J1-E2 codes: the degraded preview card with the disabled button. */
export function isBlockedCode(code: string): boolean {
  return code === "paid_content" || code === "drm_content";
}

// ---------------------------------------------------------------------------
// The J2 card's projections (T 2.6)
// ---------------------------------------------------------------------------

/**
 * The first selectable mode's code (J2 step 2's default tab): the first
 * probed mode without a refusal, in the engine's tab order
 * (posts/likes/collections for author links; the single listing for
 * variant links).
 * `null` when every mode is refused — the create action stays disabled.
 */
export function firstSelectableMode(probe: ListingProbe): string | null {
  return probe.modes.find((mode) => mode.refusal === null)?.kind ?? null;
}

/**
 * Whether the probe's link was a J2 variant (collection/music page, T 2.2's
 * classification): a single posts-semantics listing whose mode code is
 * the variant's own (`collection` / `music_page`). The variant link
 * renders the variant card (badge + the page id), not the author card.
 */
export function isVariantProbe(probe: ListingProbe): boolean {
  return (
    probe.modes.length === 1 &&
    (probe.modes[0].kind === "collection" || probe.modes[0].kind === "music_page")
  );
}

/**
 * The listing-mode layer the selected tab maps to (the naming tree's
 * mode directory): `author_posts` and both variants → `post`,
 * `author_likes` → `like`, `author_collections` → `collect`. Any other
 * spelling falls back to `post`.
 */
export function modeOfKind(kind: string | null): "post" | "like" | "collect" {
  switch (kind) {
    case "author_likes":
      return "like";
    case "author_collections":
      return "collect";
    default:
      return "post";
  }
}

/** Whether a status is terminal (`done` / `failed`). */
export function isTerminalStatus(status: WorkStatus): boolean {
  return status.phase === "done" || status.phase === "failed";
}

/**
 * The recognition-success signal for the paste history (T U.14, IA §3):
 * the URL whose preview resolved into a card — the J1 work card
 * (`previewed`) or the J2 author/variant card (`author-card`) — the
 * moment the page records into the history. Every other state answers
 * `null`: the E1 refusal (`rejected`) and the E2 paid refusal
 * (`blocked`) never enter (a paid link is not re-pasteable — its
 * collect is disabled), the in-flight states (`previewing`,
 * `listing-probing`) have no answer yet, and the probe refusal
 * (`listing-rejected`) recognized nothing.
 */
export function recognizedUrl(bar: SmartBarState): string | null {
  return bar.kind === "previewed" || bar.kind === "author-card" ? bar.url : null;
}

/**
 * The smart bar's Enter decision (T 2.7, review item 6): what the key does for
 * the bar's current form and the (trimmed) input — the J1 rule (Enter
 * on a previewed link collects), the J2 rule (Enter on the author card
 * triggers the create — the form's primary action; a probe in flight
 * does nothing), and the fallback (Enter previews the input). The J2
 * forms never re-walk the J1 preview→deferred→probe chain for the SAME
 * link (the flicker the fix closes); a DIFFERENT input previews fresh.
 */
export function enterAction(state: JourneyState, url: string): EnterAction {
  const trimmed = url.trim();
  switch (state.bar.kind) {
    case "previewed":
      if (trimmed && state.bar.url === trimmed) return "collect";
      return trimmed ? "preview" : "none";
    case "author-card":
      if (trimmed && state.bar.url === trimmed) return "create";
      return trimmed ? "preview" : "none";
    case "listing-probing":
      // In flight: Enter never re-walks (the flicker guard).
      if (trimmed && state.bar.url !== trimmed) return "preview";
      return "none";
    case "listing-rejected":
      // A refused probe for the same link retries the probe directly —
      // no J1 walk; a different link previews fresh.
      if (trimmed && state.bar.url === trimmed) return "reprobe";
      return trimmed ? "preview" : "none";
    default:
      return trimmed ? "preview" : "none";
  }
}

/** What the smart bar's Enter does (see {@link enterAction}). */
export type EnterAction =
  /** Collect the previewed link (J1 step 2a). */
  | "collect"
  /** Trigger the author card's create (J2 step 4 — the form's primary action). */
  | "create"
  /** Retry the refused probe directly (the J2 surface's own retry). */
  | "reprobe"
  /** Preview the input (a fresh journey). */
  | "preview"
  /** Nothing (empty input, or an in-flight probe). */
  | "none";

/**
 * The download progress as a 0..1 fraction — `null` when the total is
 * unknown (an indeterminate bar, never a fake percentage — the progress
 * spec's rule).
 */
export function progressFraction(status: WorkStatus): number | null {
  if (status.phase !== "downloading") return null;
  if (status.total === null || status.total <= 0) return null;
  return Math.min(status.downloaded / status.total, 1);
}

/** One run's display name: the card's title, the seeded display name, else the url. */
export function runDisplayName(run: RunView): string {
  const title = run.card?.title?.trim();
  if (title) return title;
  const seeded = run.display_name?.trim();
  if (seeded) return seeded;
  return run.url;
}

/** The work directory of a done run (the open-folder target), if files exist. */
export function runDirectory(run: RunView): string | null {
  if (run.status.phase !== "done" || run.status.files.length === 0) return null;
  const [first] = run.status.files;
  const separator = first.path.lastIndexOf("/");
  return separator === -1 ? first.path : first.path.slice(0, separator);
}

/** Formats a byte count for the in-progress row (e.g. `1.4 MB`). */
export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = -1;
  do {
    value /= 1024;
    unit += 1;
  } while (value >= 1024 && unit < units.length - 1);
  return `${value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

/** Projects a snapshot into a run row (no card context). */
function toRunView(snapshot: WorkRunSnapshot): RunView {
  return {
    run_id: snapshot.run_id,
    url: snapshot.url,
    display_name: snapshot.display_name ?? null,
    status: snapshot.status,
    outcome: snapshot.outcome,
    card: null,
    // A parsed list kind names a batch run (review item 3's toast guard for
    // rows that arrive through events — a page remount mid-run); a
    // single-work parse (or nothing parsed yet) is J1.
    batch: isListKindParsed(snapshot.parsed),
  };
}

/** Whether a parsed target names a batch (J2 listing) target. */
function isListKindParsed(parsed: WorkRunSnapshot["parsed"]): boolean {
  if (!parsed) return false;
  return (
    parsed.kind === "author_posts" ||
    parsed.kind === "author_likes" ||
    parsed.kind === "author_collections"
  );
}

/** Applies one snapshot to an existing run row, creating the toast once. */
function applySnapshot(
  state: JourneyState,
  snapshot: WorkRunSnapshot,
  existing: RunView,
): JourneyState {
  const wasTerminal = isTerminalStatus(existing.status);
  const runs = state.runs.map((run) =>
    run.run_id === snapshot.run_id
      ? {
          ...run,
          url: snapshot.url,
          display_name: run.display_name ?? snapshot.display_name ?? null,
          status: snapshot.status,
          outcome: snapshot.outcome,
          // The parsed kind names batch runs once the parse lands
          // (rows seeded before the parse stay batchless until then).
          batch: run.batch || isListKindParsed(snapshot.parsed),
        }
      : run,
  );
  // The completion toast fires exactly once — on the first terminal
  // `done` snapshot a J1 run lands (J1 step 3). Batch runs converge
  // away from it (review item 3): the task center is the batch journey's
  // completion surface, not the J1 toast.
  if (!wasTerminal && snapshot.status.phase === "done" && !existing.batch) {
    const updated = runs.find((run) => run.run_id === snapshot.run_id) ?? existing;
    const toast: ToastView = {
      toast_id: `run-${snapshot.run_id}`,
      run_id: snapshot.run_id,
      title: runDisplayName(updated),
      dir: runDirectory(updated),
      kind: "collected",
    };
    if (!state.toasts.some((existingToast) => existingToast.toast_id === toast.toast_id)) {
      return { ...state, runs, toasts: [...state.toasts, toast] };
    }
  }
  return { ...state, runs };
}
