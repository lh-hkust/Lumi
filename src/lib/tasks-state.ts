/**
 * The task-center state machine (T 2.7, J2 step 5 — L3-testable core):
 * the pure reducer behind the `/tasks` page — the run rows, the
 * expanded item detail, the retry/cancel action surfaces, and the
 * J2-E backing-off countdown anchors.
 *
 * Extracted from the page on purpose (the phase's test strategy): the
 * row transitions are pure functions of events, so the fixture-matrix
 * scenarios run headless in vitest (`src/lib/tasks-state.test.ts`)
 * while the page stays a thin event-wiring shell (IPC in, events out).
 * The reducer owns no I/O and no clock: the backing-off countdown
 * anchors record the remaining seconds and the arrival time; the
 * renderer computes the displayed value (a local countdown, no events
 * — T 2.3's design).
 *
 * IA-03's partial-update contract lives here as structural sharing:
 * a `row-updated` event replaces exactly one row object; every other
 * row keeps its identity, so the memoized row components re-render
 * only the changed row (scrolling never re-renders the whole table).
 */

import type { TaskItem, TaskRunRow } from "@/lib/tasks";

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The page's status: the initial load, the loaded surface, the failure. */
export type TasksLoadStatus = "loading" | "ready" | "error";

/** One backing-off countdown anchor: the wait's start facts. */
export interface BackingOffAnchor {
  /** The wait's full length, in seconds, at its start. */
  remaining_secs: number;
  /** When the anchor landed (epoch ms) — the countdown's zero point. */
  since: number;
}

/** The task center's state. */
export interface TasksState {
  /** The initial load's status. */
  status: TasksLoadStatus;
  /** The load failure's code, when `status` is `"error"`. */
  load_error: string | null;
  /** Every run row, newest first (run id descending). */
  rows: TaskRunRow[];
  /** The expanded run's id (the item detail); `null` when collapsed. */
  expanded: number | null;
  /** The expanded run's items, keyed by run id (the detail cache). */
  items: Record<number, TaskItem[]>;
  /** The item detail's in-flight state (the expand action's busy face). */
  items_loading: boolean;
  /** The run ids with a cancel in flight (FB-03 busy — repeat clicks disabled). */
  canceling: number[];
  /** The item ids with a retry in flight (FB-03 busy). */
  retrying: number[];
  /** One transient action rejection, inline on its row (the state machine's refusal). */
  action_error: { run_id: number; code: string } | null;
  /** The J2-E countdown anchors, keyed by run id (the local countdown's data). */
  backing_off: Record<number, BackingOffAnchor>;
  /** The countdown ticker's revision (bumped by the 1s tick). */
  tick: number;
}

/** The initial state: loading, no rows. */
export function initialTasksState(): TasksState {
  return {
    status: "loading",
    load_error: null,
    rows: [],
    expanded: null,
    items: {},
    items_loading: false,
    canceling: [],
    retrying: [],
    action_error: null,
    backing_off: {},
    tick: 0,
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One task-center event — everything the page dispatches. */
export type TasksEvent =
  /** The initial listing resolved. */
  | { type: "loaded"; rows: TaskRunRow[] }
  /** The initial listing failed (the retry affordance's state). */
  | { type: "load-failed"; code: string }
  /** One row refreshed (the event bridge's single-row update). */
  | { type: "row-updated"; row: TaskRunRow }
  /** The action rejection cleared. */
  | { type: "action-error-dismissed" }
  /** A run's detail expanded or collapsed. */
  | { type: "expand-toggled"; run_id: number }
  /** The expanded run's items resolved. */
  | { type: "items-loaded"; run_id: number; items: TaskItem[] }
  /** The items query failed (the detail shows the retry affordance). */
  | { type: "items-failed" }
  /** A cancel was submitted (FB-03 busy). */
  | { type: "cancel-submitted"; run_id: number }
  /** A cancel resolved or was refused (the busy face clears either way). */
  | { type: "cancel-settled"; run_id: number; code: string | null }
  /** A retry was submitted (FB-03 busy). */
  | { type: "retry-submitted"; item_id: number; run_id: number }
  /** A retry resolved (the row/items refresh carries the outcome). */
  | { type: "retry-settled"; item_id: number }
  /** A retry was refused (the busy face clears, the notice lands). */
  | { type: "retry-refused"; item_id: number; run_id: number; code: string }
  /** A task rebind resolved (T 3.4, FR-AC-07-H1): `code` carries the
   * refusal when the new binding's session refused; `null` landed. */
  | { type: "rebind-settled"; run_id: number; code: string | null }
  /** The 1s countdown tick (the local countdown's advance). */
  | { type: "tick" };

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** Applies one event to the task-center state (pure). */
export function tasksReducer(state: TasksState, event: TasksEvent): TasksState {
  switch (event.type) {
    case "loaded": {
      // Newest-first by run id (the IPC's own order, normalized here so
      // an unsorted delivery cannot flip the sections).
      const rows = [...event.rows].sort((a, b) => b.run_id - a.run_id);
      return {
        ...state,
        status: "ready",
        load_error: null,
        rows,
        // Re-anchor the countdowns from the loaded rows' live phases.
        backing_off: anchorsOf(rows),
      };
    }

    case "load-failed":
      return { ...state, status: "error", load_error: event.code };

    case "row-updated": {
      // IA-03's partial update: exactly the touched row's object is
      // replaced; every other row keeps its identity (the memoized row
      // components skip). A row that aged out of the listing appends
      // (a fresh run's first snapshot may beat the refresh listing).
      const known = state.rows.some((row) => row.run_id === event.row.run_id);
      const rows = known
        ? state.rows.map((row) => (row.run_id === event.row.run_id ? event.row : row))
        : [event.row, ...state.rows];
      // Rows keep the newest-first order by run id.
      rows.sort((a, b) => b.run_id - a.run_id);
      // Re-anchor the touched run's countdown (set when its live phase
      // is backing_off; cleared otherwise).
      const anchor = anchorOf(event.row);
      let backing_off = state.backing_off;
      if (anchor) {
        if (
          !state.backing_off[event.row.run_id] ||
          state.backing_off[event.row.run_id]!.remaining_secs !== anchor.remaining_secs
        ) {
          backing_off = { ...state.backing_off, [event.row.run_id]: anchor };
        }
      } else if (event.row.run_id in state.backing_off) {
        backing_off = { ...state.backing_off };
        delete backing_off[event.row.run_id];
      }
      return { ...state, rows, backing_off };
    }

    case "action-error-dismissed":
      return { ...state, action_error: null };

    case "expand-toggled": {
      if (state.expanded === event.run_id) {
        return { ...state, expanded: null, items_loading: false };
      }
      return { ...state, expanded: event.run_id, items_loading: true, action_error: null };
    }

    case "items-loaded": {
      return {
        ...state,
        items: { ...state.items, [event.run_id]: event.items },
        // A late answer for a collapsed row (the user moved on) still
        // caches, but the busy face is gone.
        items_loading: state.expanded === event.run_id ? false : state.items_loading,
      };
    }

    case "items-failed":
      return { ...state, items_loading: false };

    case "cancel-submitted":
      if (state.canceling.includes(event.run_id)) return state;
      return { ...state, canceling: [...state.canceling, event.run_id] };

    case "cancel-settled": {
      const canceling = state.canceling.filter((run_id) => run_id !== event.run_id);
      if (event.code === null) {
        // The store row flipped; the event bridge's refresh lands next.
        return { ...state, canceling, action_error: null };
      }
      return {
        ...state,
        canceling,
        action_error: { run_id: event.run_id, code: event.code },
      };
    }

    case "retry-submitted":
      if (state.retrying.includes(event.item_id)) return state;
      return { ...state, retrying: [...state.retrying, event.item_id], action_error: null };

    case "retry-settled":
      return { ...state, retrying: state.retrying.filter((id) => id !== event.item_id) };

    case "retry-refused":
      return {
        ...state,
        retrying: state.retrying.filter((id) => id !== event.item_id),
        action_error: { run_id: event.run_id, code: event.code },
      };

    case "rebind-settled":
      // A landed rebind carries no row change of its own (the binding
      // chip re-renders on the next row refresh); a refusal lands the
      // row's inline notice (the login_expired copy prompts re-login).
      if (event.code === null) {
        return { ...state, action_error: null };
      }
      return {
        ...state,
        action_error: { run_id: event.run_id, code: event.code },
      };

    case "tick":
      // The revision bump re-renders the countdown rows only (the
      // anchors themselves are immutable).
      return { ...state, tick: state.tick + 1 };

    default: {
      // Exhaustiveness guard: a new event type must extend the reducer.
      const never: never = event;
      return never;
    }
  }
}

// ---------------------------------------------------------------------------
// Projections (pure helpers the rows render from)
// ---------------------------------------------------------------------------

/** The run states that keep a row in the active partition (TSK-02's non-terminal set). */
const ACTIVE_STATES: ReadonlySet<string> = new Set(["queued", "running", "finishing"]);

/** Whether a row belongs to the active partition. */
export function isActiveRow(row: TaskRunRow): boolean {
  return ACTIVE_STATES.has(row.state);
}

/** The partitions: the active rows (list order) and the history rows (newest first). */
export function partitionRows(rows: TaskRunRow[]): { active: TaskRunRow[]; history: TaskRunRow[] } {
  const active: TaskRunRow[] = [];
  const history: TaskRunRow[] = [];
  for (const row of rows) {
    if (isActiveRow(row)) active.push(row);
    else history.push(row);
  }
  return { active, history };
}

/** Whether the page's surface is the empty state (no runs at all). */
export function isTasksEmpty(state: TasksState): boolean {
  return state.status === "ready" && state.rows.length === 0;
}

/**
 * Whether the 1s tick should run (the page's timer condition, pure so
 * the lifecycle is testable): any active row — its duration renders from
 * the wall clock while running (a row-updated event alone does not
 * move the clock; without the tick a downloading run's duration
 * freezes at the last event's reading) — or any backing-off anchor
 * (the J2-E countdown). An all-terminal list with no anchors answers
 * false: no resident timer for an idle surface.
 */
export function shouldTick(state: TasksState): boolean {
  return state.rows.some(isActiveRow) || Object.keys(state.backing_off).length > 0;
}

/**
 * The J2-E countdown's current value: the anchor's remaining seconds
 * minus the elapsed time since it landed, floored at zero. `null` when
 * the row carries no anchor (not backing off).
 */
export function backingOffRemaining(state: TasksState, run_id: number, now: number): number | null {
  const anchor = state.backing_off[run_id];
  if (!anchor) return null;
  const elapsed = Math.max(0, Math.floor((now - anchor.since) / 1000));
  return Math.max(0, anchor.remaining_secs - elapsed);
}

/** Formats a countdown's seconds as `mm:ss` (J2-E's ~mm:ss). */
export function formatCountdown(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return `${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
}

/**
 * The run duration in seconds (review item 2's chosen caliber — the T 2.4
 * "sweep-moment clock" convention, documented in the delivery report): the
 * execution window `started_at → finished_at` (or `now` while
 * running). `null` while queued (no execution window yet — the row's
 * state text carries the waiting).
 */
export function runDurationSeconds(row: TaskRunRow, now: number): number | null {
  if (!row.started_at) return null;
  const start = Date.parse(row.started_at);
  if (Number.isNaN(start)) return null;
  const end = row.finished_at ? Date.parse(row.finished_at) : now;
  if (Number.isNaN(end)) return null;
  return Math.max(0, Math.floor((end - start) / 1000));
}

/** Formats a duration in seconds into minute/second parts (the caller's i18n renders them). */
export function formatDurationParts(seconds: number): { minutes: number; seconds: number } {
  return { minutes: Math.floor(seconds / 60), seconds: seconds % 60 };
}

/** The current-action copy keys (the typed `t()` literal union). */
export type TasksActionKey =
  | "tasks.action.pending"
  | "tasks.action.parsing"
  | "tasks.action.fetching"
  | "tasks.action.downloading"
  | "tasks.action.backing_off"
  | "tasks.action.registering";

/** The current action's i18n key + params for a row's live phase (current-action copy). */
export function actionCopy(
  row: TaskRunRow,
  remaining: number | null,
): { key: TasksActionKey; params?: Record<string, string | number> } | null {
  const live = row.live;
  if (!live) return null;
  switch (live.phase) {
    case "pending":
      return { key: "tasks.action.pending" };
    case "parsing":
      return { key: "tasks.action.parsing" };
    case "fetching":
      return { key: "tasks.action.fetching" };
    case "downloading":
      return {
        key: "tasks.action.downloading",
        params: { index: live.index, count: live.count },
      };
    case "backing_off":
      return {
        key: "tasks.action.backing_off",
        params: remaining !== null ? { time: formatCountdown(remaining) } : undefined,
      };
    case "registering":
      return { key: "tasks.action.registering" };
    case "done":
      // The terminal face renders through the state badge, not a live action.
      return null;
    case "failed":
      return null;
    default:
      return null;
  }
}

/** Whether a row's cancel is enabled (§3.2: `running → cancelled` is the only edge). */
export function canCancel(row: TaskRunRow): boolean {
  return row.state === "running";
}

// ---------------------------------------------------------------------------
// UX-R1-10 — the 0-progress fallback note
// ---------------------------------------------------------------------------

/**
 * The neutral 0-progress hint's threshold: a `running` run that has
 * discovered nothing for at least this long renders the lightweight
 * "still waiting" note (UX-R1-10). A listing's first page normally
 * lands within seconds, so a row this old with zero discoveries is
 * genuinely anomalous (the audit's zombie-row case sat past six
 * minutes with no explanation); three minutes keeps the note off
 * ordinary slow-but-alive fetches.
 */
export const ZERO_PROGRESS_HINT_AFTER_SECS = 180;

/** The 0-progress note's i18n keys (the typed `t()` literal union). */
export type ZeroProgressNoteKey = "tasks.zero_progress.queued" | "tasks.zero_progress.waiting";

/** A 0-progress row's lightweight explanation (UX-R1-10): key + params. */
export interface ZeroProgressNote {
  /** Which explanation this row renders. */
  key: ZeroProgressNoteKey;
  /** The note's elapsed-minutes figure (floored at zero). */
  minutes: number;
}

/**
 * How long a row has sat in the concurrency queue (UX-R1-10's queued
 * branch): seconds since `queued_at`, `null` when the timestamp is
 * missing or unparseable (serde-drift hostile rows — no fabricated
 * figure).
 */
export function queueWaitSeconds(row: TaskRunRow, now: number): number | null {
  if (!row.queued_at) return null;
  const queued = Date.parse(row.queued_at);
  if (Number.isNaN(queued)) return null;
  return Math.max(0, Math.floor((now - queued) / 1000));
}

/**
 * A 0-discoveries row's lightweight note (UX-R1-10), purely data-driven:
 *
 * - `queued` — the run state machine's own signal: the row sits before
 *   the global concurrency gate (TSK-05; the `Queued → Running` edge's
 *   own gate-acquisition wait). The note explains the zero counters
 *   with the queue vocabulary the plans page shares.
 * - `running` with zero discoveries for at least
 *   [`ZERO_PROGRESS_HINT_AFTER_SECS`] — no per-run signal exists for the
 *   TSK-03 merge (the flag is scheduler process-memory, surfaced only
 *   as the plans page's next-run projection), so this branch is the
 *   deliberately neutral time-based hint: "still waiting on the
 *   platform, possibly queued or merged-wait". It judges only the row's
 *   own data (state, counters, timestamps) — never a task's identity or
 *   origin.
 *
 * `null` otherwise: progress exists (discovered > 0), the run is
 * terminal (its own face explains it), the execution window is too
 * young, or the timestamps are hostile (no fabricated figure).
 */
export function zeroProgressNote(row: TaskRunRow, now: number): ZeroProgressNote | null {
  if (row.state === "queued") {
    const wait = queueWaitSeconds(row, now);
    return { key: "tasks.zero_progress.queued", minutes: Math.floor((wait ?? 0) / 60) };
  }
  if (row.state === "running" && row.stats.discovered === 0) {
    const duration = runDurationSeconds(row, now);
    if (duration === null || duration < ZERO_PROGRESS_HINT_AFTER_SECS) return null;
    return { key: "tasks.zero_progress.waiting", minutes: Math.floor(duration / 60) };
  }
  return null;
}

/**
 * Whether a row's cancel is *visible but disabled* — the queued case
 * (the state machine's own rejection: a gate-queued run reaches
 * running first and cancels there; the row's hint says so).
 */
export function isCancelDisabledHint(row: TaskRunRow): boolean {
  return row.state === "queued";
}

/** Whether an item's retry is enabled (failed + budget left; §3.3). */
export function canRetryItem(item: TaskItem): boolean {
  return item.state === "failed" && item.attempt_count < 3;
}

/** Whether an item's retry is *visible but disabled* (the exhausted budget). */
export function isRetryDisabledHint(item: TaskItem): boolean {
  return item.state === "failed" && item.attempt_count >= 3;
}

// ---------------------------------------------------------------------------
// The countdown anchors
// ---------------------------------------------------------------------------

/** One row's backing-off anchor, when its live phase is a backoff. */
function anchorOf(row: TaskRunRow): BackingOffAnchor | null {
  if (row.live?.phase === "backing_off") {
    return { remaining_secs: row.live.remaining_secs, since: Date.now() };
  }
  return null;
}

/** The anchor map for a whole listing (the initial load). */
function anchorsOf(rows: TaskRunRow[]): Record<number, BackingOffAnchor> {
  const anchors: Record<number, BackingOffAnchor> = {};
  for (const row of rows) {
    const anchor = anchorOf(row);
    if (anchor) anchors[row.run_id] = anchor;
  }
  return anchors;
}
