/**
 * The J1 journey state machine (T 1.9, L3-testable core): the pure
 * reducer behind the library page — the smart bar, the preview card,
 * the config drawer, the in-progress runs, and the completion toasts.
 *
 * Extracted from the page on purpose (the phase's test strategy): the
 * journey's state transitions are pure functions of events, so the
 * paste-sample → UI-state scenarios run headless in vitest
 * (`src/lib/journey-state.test.ts`) while the page stays a thin
 * event-wiring shell. The reducer owns no I/O: the page performs the
 * IPC and dispatches the results as events.
 *
 * The state machine mirrors J1 step for step:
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
 */

import type {
  DownloadOptions,
  NamingPreview,
  PreviewCard,
  WorkOutcome,
  WorkRunSnapshot,
  WorkStatus,
} from "@/lib/acquisition";

// ---------------------------------------------------------------------------
// The bar and its preview
// ---------------------------------------------------------------------------

/** The smart bar's journey state (J1 step 1 + E1/E2). */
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
  | { kind: "rejected"; url: string; code: string };

// ---------------------------------------------------------------------------
// Runs and toasts
// ---------------------------------------------------------------------------

/** One run row: the snapshot plus the preview card it started from. */
export interface RunView {
  run_id: number;
  url: string;
  status: WorkStatus;
  /** The run's outcome facts, once terminal. */
  outcome: WorkOutcome | null;
  /** The card the run started from (the display name's source). */
  card: PreviewCard | null;
}

/** One completion toast (J1 step 3): collected · open folder / view details. */
export interface ToastView {
  toast_id: string;
  run_id: number;
  /** The display name (the card's title, or the url). */
  title: string;
  /** The work directory's root-relative path (the open-folder target). */
  dir: string | null;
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
  /** The drawer opened/closed. */
  | { type: "drawer-toggled" }
  /** The drawer's options changed (switches/quality/template). */
  | { type: "options-changed"; options: DownloadOptions }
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

    case "drawer-toggled":
      return { ...state, drawerOpen: !state.drawerOpen };

    case "options-changed":
      return { ...state, options: event.options };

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
              status: { phase: "pending" },
              outcome: null,
              card: event.card,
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

/** Whether a status is terminal (`done` / `failed`). */
export function isTerminalStatus(status: WorkStatus): boolean {
  return status.phase === "done" || status.phase === "failed";
}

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

/** One run's display name: the card's title, else the pasted url. */
export function runDisplayName(run: RunView): string {
  const title = run.card?.title?.trim();
  if (title) return title;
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
    status: snapshot.status,
    outcome: snapshot.outcome,
    card: null,
  };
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
      ? { ...run, url: snapshot.url, status: snapshot.status, outcome: snapshot.outcome }
      : run,
  );
  // The completion toast fires exactly once — on the first terminal
  // `done` snapshot a run lands (J1 step 3).
  if (!wasTerminal && snapshot.status.phase === "done") {
    const updated = runs.find((run) => run.run_id === snapshot.run_id) ?? existing;
    const toast: ToastView = {
      toast_id: `run-${snapshot.run_id}`,
      run_id: snapshot.run_id,
      title: runDisplayName(updated),
      dir: runDirectory(updated),
    };
    if (!state.toasts.some((existingToast) => existingToast.toast_id === toast.toast_id)) {
      return { ...state, runs, toasts: [...state.toasts, toast] };
    }
  }
  return { ...state, runs };
}
