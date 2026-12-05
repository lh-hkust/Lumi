/**
 * The schedules page's state machine (T 3.8, FR-SC-07 / J5 —
 * L3-testable core): the pure reducer behind the `/schedules` page —
 * the schedule rows, the expanded run history, the enable/disable
 * actions, and the edit dialog's busy/refusal surfaces.
 *
 * Extracted from the page on purpose (the phase's test strategy, the
 * tasks page's own shape): the row transitions are pure functions of
 * events, so the fixture matrices run headless in vitest
 * (`src/lib/schedules-state.test.ts`) while the page stays a thin
 * event-wiring shell (IPC in, run_progress events out).
 *
 * The next-run column's NULL/past semantics (task-model §4's 2026-12
 * read) resolve here as a pure projection
 * ([`nextRunPresentation`]): `NULL` + active run = TSK-03's merged
 * wait; `NULL` + disabled = TSK-04; a past stamp on an active task =
 * the scheduler's honest gate hint (idle window waiting / due now).
 */

import type { ScheduleRow } from "@/lib/schedules";

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The page's status: the initial load, the loaded surface, the failure. */
export type SchedulesLoadStatus = "loading" | "ready" | "error";

/** The schedules page's state. */
export interface SchedulesState {
  /** The initial load's status. */
  status: SchedulesLoadStatus;
  /** The load failure's code, when `status` is `"error"`. */
  load_error: string | null;
  /** Every schedule row (task-id order, the IPC's own order). */
  rows: ScheduleRow[];
  /** The expanded row's task id (the run history); `null` when collapsed. */
  expanded: number | null;
  /** The expanded row's runs, keyed by task id (the history cache). */
  runs: Record<number, import("@/lib/schedules").ScheduleRun[]>;
  /** The run history's in-flight state (the expand action's busy face). */
  runs_loading: boolean;
  /** The run history's failure code, when the query failed. */
  runs_error: string | null;
  /** The task ids with a toggle in flight (FB-03 busy — repeat clicks disabled). */
  toggling: number[];
  /** The edit dialog's task id; `null` when closed. */
  editing: number | null;
  /** The edit save is in flight (FB-03 busy). */
  edit_busy: boolean;
  /** The edit save's failure code, inline in the dialog. */
  edit_error: string | null;
  /** One transient toggle refusal, inline on its row. */
  action_error: { task_id: number; code: string } | null;
}

/** The initial state: loading, no rows. */
export function initialSchedulesState(): SchedulesState {
  return {
    status: "loading",
    load_error: null,
    rows: [],
    expanded: null,
    runs: {},
    runs_loading: false,
    runs_error: null,
    toggling: [],
    editing: null,
    edit_busy: false,
    edit_error: null,
    action_error: null,
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One schedules-page event — everything the page dispatches. */
export type SchedulesEvent =
  /** The initial listing (or an action-settle refresh) resolved. */
  | { type: "loaded"; rows: ScheduleRow[] }
  /** The listing failed (the retry affordance's state). */
  | { type: "load-failed"; code: string }
  /** A toggle was submitted (FB-03 busy). */
  | { type: "toggle-submitted"; task_id: number }
  /** A toggle resolved or was refused (the busy face clears either way). */
  | { type: "toggle-settled"; task_id: number; code: string | null }
  /** The toggle refusal notice cleared. */
  | { type: "action-error-dismissed" }
  /** A row's run history expanded or collapsed. */
  | { type: "expand-toggled"; task_id: number }
  /** The expanded row's runs resolved. */
  | { type: "runs-loaded"; task_id: number; runs: import("@/lib/schedules").ScheduleRun[] }
  /** The runs query failed (the history's retry affordance). */
  | { type: "runs-failed" }
  /** The edit dialog opened for a row. */
  | { type: "edit-opened"; task_id: number }
  /** The edit dialog closed (cancel or after a settled save). */
  | { type: "edit-closed" }
  /** The edit save was submitted (FB-03 busy). */
  | { type: "edit-submitted" }
  /** The edit save resolved or was refused (the dialog's inline notice on refusal). */
  | { type: "edit-settled"; code: string | null };

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** Applies one event to the schedules state (pure). */
export function schedulesReducer(state: SchedulesState, event: SchedulesEvent): SchedulesState {
  switch (event.type) {
    case "loaded":
      return { ...state, status: "ready", load_error: null, rows: event.rows };

    case "load-failed":
      return { ...state, status: "error", load_error: event.code };

    case "toggle-submitted":
      if (state.toggling.includes(event.task_id)) return state;
      return { ...state, toggling: [...state.toggling, event.task_id] };

    case "toggle-settled": {
      const toggling = state.toggling.filter((task_id) => task_id !== event.task_id);
      if (event.code === null) {
        // The task row flipped; the action-settle refresh (or the
        // event bridge's re-read) lands the new state next.
        return { ...state, toggling, action_error: null };
      }
      return {
        ...state,
        toggling,
        action_error: { task_id: event.task_id, code: event.code },
      };
    }

    case "action-error-dismissed":
      return { ...state, action_error: null };

    case "expand-toggled": {
      if (state.expanded === event.task_id) {
        return { ...state, expanded: null, runs_loading: false, runs_error: null };
      }
      return { ...state, expanded: event.task_id, runs_loading: true, runs_error: null };
    }

    case "runs-loaded": {
      return {
        ...state,
        runs: { ...state.runs, [event.task_id]: event.runs },
        // A late answer for a collapsed row (the user moved on) still
        // caches, but the busy face is gone.
        runs_loading: state.expanded === event.task_id ? false : state.runs_loading,
      };
    }

    case "runs-failed":
      return { ...state, runs_loading: false, runs_error: "network" };

    case "edit-opened":
      return { ...state, editing: event.task_id, edit_busy: false, edit_error: null };

    case "edit-closed":
      return { ...state, editing: null, edit_busy: false, edit_error: null };

    case "edit-submitted":
      if (state.edit_busy) return state;
      return { ...state, edit_busy: true, edit_error: null };

    case "edit-settled": {
      if (event.code === null) {
        // Saved; the store cleared the stale projection and the kicked
        // scheduler recomputes it — the action-settle refresh carries
        // the row. The dialog closes.
        return { ...state, edit_busy: false, editing: null, edit_error: null };
      }
      return { ...state, edit_busy: false, edit_error: event.code };
    }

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

/** Whether the page's surface is the empty state (feedback §3's plan-page row). */
export function isSchedulesEmpty(state: SchedulesState): boolean {
  return state.status === "ready" && state.rows.length === 0;
}

/**
 * The next-run column's presentation (the NULL/past semantics,
 * resolved as data so the reducer tests pin them):
 *
 * * `disabled` — the task's own state (TSK-04: disabled tasks neither trigger nor catch up);
 * * `merged` — a NULL projection **with** an active run: TSK-03's
 *   "previous run in progress; this trigger merged" (the trigger that arrived while the
 *   previous run still executes; the makeup arms at its terminal);
 * * `pending-first` — a NULL projection with no active run: a fresh
 *   save the scheduler has not evaluated yet, or the armed makeup in
 *   its fire window — both resolve within one evaluation (due now);
 * * `time` — a future projection: the formatted instant;
 * * `due` — a past projection on an active **interval** task: the
 *   scheduler is between the due instant and the fire (or the startup
 *   wave holds it) — due now, never an overdue alarm;
 * * `waiting-idle` — a past projection on an active **idle** task:
 *   the min gap is satisfied and the projection is the scheduler's
 *   gate hint — the fire waits for the idle window (TSK-08/09).
 */
export type NextRunView =
  | { kind: "disabled" }
  | { kind: "merged" }
  | { kind: "pending-first" }
  | { kind: "time"; at: number }
  | { kind: "due" }
  | { kind: "waiting-idle" };

/** Resolves one row's next-run presentation (pure). */
export function nextRunPresentation(row: ScheduleRow, now: number): NextRunView {
  if (row.state === "disabled") return { kind: "disabled" };
  if (row.next_run_at === null) {
    return row.has_active_run ? { kind: "merged" } : { kind: "pending-first" };
  }
  const at = Date.parse(row.next_run_at);
  if (Number.isNaN(at)) return { kind: "pending-first" };
  if (at > now) return { kind: "time", at };
  return row.trigger.kind === "idle" ? { kind: "waiting-idle" } : { kind: "due" };
}

/**
 * The mode column's readable period (every 6h / min gap 4h): the
 * trigger's seconds as hours, trimmed of trailing zeros (24, 1.5).
 */
export function periodHours(secs: number): string {
  const hours = secs / 3600;
  return Number.isInteger(hours) ? String(hours) : String(Number(hours.toFixed(2)));
}

/** Whether a row's run history is the expanded one. */
export function isExpanded(state: SchedulesState, task_id: number): boolean {
  return state.expanded === task_id;
}
