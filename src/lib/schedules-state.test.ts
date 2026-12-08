import { describe, expect, it } from "vitest";

import type { ScheduleRow } from "@/lib/schedules";
import {
  initialSchedulesState,
  isSchedulesEmpty,
  nextRunPresentation,
  periodHours,
  schedulesReducer,
} from "@/lib/schedules-state";

// The L3 scenario suite for the schedules page (T 3.8 test strategy):
// fixture schedule matrices drive the pure reducer — the listing load,
// the toggle/edit busy surfaces, the run-history expansion, the
// empty-state transition — and pin the next-run column's NULL/past
// semantics (task-model §4's 2026-12 read: the merge wait, the
// disabled drop, the idle gate hint) as pure projections.

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/** A schedule row fixture with the J5 step-3 spread. */
function scheduleRow(overrides: Partial<ScheduleRow> = {}): ScheduleRow {
  return {
    task_id: 1,
    title: "Sample author",
    mode: "author_posts",
    platform: "douyin",
    state: "active",
    trigger: { kind: "interval", secs: 6 * 3600 },
    next_run_at: "2026-12-06T00:00:00Z",
    has_active_run: false,
    ...overrides,
  };
}

/** A wall clock pinned between the fixtures' stamps (2026-12-05T12:00Z). */
const NOW = Date.parse("2026-12-05T12:00:00Z");

/** A future stamp the `time` presentations read. */
const FUTURE = "2026-12-06T00:00:00Z";

/** A past stamp the gate-hint presentations read. */
const PAST = "2026-12-05T00:00:00Z";

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: Parameters<typeof schedulesReducer>[1][]) {
  return events.reduce(schedulesReducer, initialSchedulesState());
}

// ---------------------------------------------------------------------------
// The listing and the empty state
// ---------------------------------------------------------------------------

describe("the listing loads and the empty state follows the rows", () => {
  it("loads ready with the rows in the delivered order", () => {
    const final = drive([
      { type: "loaded", rows: [scheduleRow({ task_id: 2 }), scheduleRow({ task_id: 1 })] },
    ]);
    expect(final.status).toBe("ready");
    expect(final.rows.map((row) => row.task_id)).toEqual([2, 1]);
  });

  it("the load failure lands the error surface with its code", () => {
    const final = drive([{ type: "load-failed", code: "disk_error" }]);
    expect(final.status).toBe("error");
    expect(final.load_error).toBe("disk_error");
  });

  it("the empty state is exactly ready-with-no-rows (feedback §3's plan-page row)", () => {
    expect(isSchedulesEmpty(initialSchedulesState())).toBe(false);
    expect(isSchedulesEmpty(drive([{ type: "loaded", rows: [] }]))).toBe(true);
    expect(isSchedulesEmpty(drive([{ type: "loaded", rows: [scheduleRow()] }]))).toBe(false);
    expect(isSchedulesEmpty(drive([{ type: "load-failed", code: "network" }]))).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// The next-run presentation (the NULL/past semantics)
// ---------------------------------------------------------------------------

describe("the next-run column resolves the projection's NULL/past semantics", () => {
  it("a future projection renders the instant (the common interval face)", () => {
    const view = nextRunPresentation(scheduleRow({ next_run_at: FUTURE }), NOW);
    expect(view).toEqual({ kind: "time", at: Date.parse(FUTURE) });
  });

  it("NULL + an active run is TSK-03's merged wait (the J5-E copy)", () => {
    const view = nextRunPresentation(scheduleRow({ next_run_at: null, has_active_run: true }), NOW);
    expect(view).toEqual({ kind: "merged" });
  });

  it("NULL + no active run is the pending first evaluation (due now)", () => {
    const view = nextRunPresentation(scheduleRow({ next_run_at: null }), NOW);
    expect(view).toEqual({ kind: "pending-first" });
  });

  it("a disabled task renders its disabled face whatever the projection says (TSK-04)", () => {
    const view = nextRunPresentation(
      scheduleRow({ state: "disabled", next_run_at: FUTURE, has_active_run: true }),
      NOW,
    );
    expect(view).toEqual({ kind: "disabled" });
  });

  it("a past projection on an active interval task is due now (never an overdue alarm)", () => {
    const view = nextRunPresentation(scheduleRow({ next_run_at: PAST }), NOW);
    expect(view).toEqual({ kind: "due" });
  });

  it("a past projection on an active idle task is the idle gate hint (waiting for idle)", () => {
    const view = nextRunPresentation(
      scheduleRow({ trigger: { kind: "idle", secs: 4 * 3600 }, next_run_at: PAST }),
      NOW,
    );
    expect(view).toEqual({ kind: "waiting-idle" });
  });

  it("a future idle projection still renders the instant (the gap counting down)", () => {
    const view = nextRunPresentation(
      scheduleRow({ trigger: { kind: "idle", secs: 4 * 3600 }, next_run_at: FUTURE }),
      NOW,
    );
    expect(view).toEqual({ kind: "time", at: Date.parse(FUTURE) });
  });

  it("an unreadable stamp degrades to due now, never a crash", () => {
    const view = nextRunPresentation(scheduleRow({ next_run_at: "not-a-stamp" }), NOW);
    expect(view).toEqual({ kind: "pending-first" });
  });
});

// ---------------------------------------------------------------------------
// The actions: toggle, edit, expand
// ---------------------------------------------------------------------------

describe("the toggle action (TSK-04's surface)", () => {
  it("submits busy and settles clean, clearing the refusal", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "toggle-submitted", task_id: 1 });
    expect(state.toggling).toEqual([1]);
    state = schedulesReducer(state, { type: "toggle-settled", task_id: 1, code: null });
    expect(state.toggling).toEqual([]);
    expect(state.action_error).toBeNull();
  });

  it("a repeat submit while busy is a no-op (FB-03)", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "toggle-submitted", task_id: 1 });
    state = schedulesReducer(state, { type: "toggle-submitted", task_id: 1 });
    expect(state.toggling).toEqual([1]);
  });

  it("a refusal lands the inline action error on its row", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "toggle-submitted", task_id: 1 });
    state = schedulesReducer(state, {
      type: "toggle-settled",
      task_id: 1,
      code: "task_state_changed",
    });
    expect(state.action_error).toEqual({ task_id: 1, code: "task_state_changed" });
    state = schedulesReducer(state, { type: "action-error-dismissed" });
    expect(state.action_error).toBeNull();
  });
});

describe("the edit dialog (FR-SC-07)", () => {
  it("opens, submits busy, and a clean settle closes with the error cleared", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "edit-opened", task_id: 1 });
    expect(state.editing).toBe(1);
    state = schedulesReducer(state, { type: "edit-submitted" });
    expect(state.edit_busy).toBe(true);
    state = schedulesReducer(state, { type: "edit-settled", code: null });
    expect(state.editing).toBeNull();
    expect(state.edit_busy).toBe(false);
    expect(state.edit_error).toBeNull();
  });

  it("a refusal (invalid_interval from the model's floor) stays open with the inline code", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "edit-opened", task_id: 1 });
    state = schedulesReducer(state, { type: "edit-submitted" });
    state = schedulesReducer(state, { type: "edit-settled", code: "invalid_interval" });
    expect(state.editing).toBe(1);
    expect(state.edit_busy).toBe(false);
    expect(state.edit_error).toBe("invalid_interval");
  });
});

describe("the run-history expansion (J5 step 4)", () => {
  it("expands (busy), caches the runs, and collapses clean", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "expand-toggled", task_id: 1 });
    expect(state.expanded).toBe(1);
    expect(state.runs_loading).toBe(true);
    state = schedulesReducer(state, {
      type: "runs-loaded",
      task_id: 1,
      runs: [
        {
          run_id: 7,
          state: "succeeded",
          stats: {
            discovered: 12,
            completed: 10,
            skipped: 2,
            failed: 0,
            rejected: 0,
            retries: 0,
          },
          failure_code: null,
          queued_at: "2026-12-04T12:00:00Z",
          started_at: "2026-12-04T12:00:05Z",
          finished_at: "2026-12-04T12:01:00Z",
        },
      ],
    });
    expect(state.runs[1]).toHaveLength(1);
    expect(state.runs_loading).toBe(false);
    state = schedulesReducer(state, { type: "expand-toggled", task_id: 1 });
    expect(state.expanded).toBeNull();
  });

  it("a late answer for a collapsed row still caches without the busy face", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "expand-toggled", task_id: 1 });
    state = schedulesReducer(state, { type: "expand-toggled", task_id: 1 });
    state = schedulesReducer(state, { type: "runs-loaded", task_id: 1, runs: [] });
    expect(state.runs[1]).toEqual([]);
    expect(state.runs_loading).toBe(false);
  });

  it("the runs query failure lands the history's error surface", () => {
    let state = drive([{ type: "loaded", rows: [scheduleRow()] }]);
    state = schedulesReducer(state, { type: "expand-toggled", task_id: 1 });
    state = schedulesReducer(state, { type: "runs-failed" });
    expect(state.runs_loading).toBe(false);
    expect(state.runs_error).toBe("network");
  });
});

// ---------------------------------------------------------------------------
// The mode column's readable period
// ---------------------------------------------------------------------------

describe("the mode column's readable period", () => {
  it("renders whole hours bare and trims fractional ones", () => {
    expect(periodHours(3600)).toBe("1");
    expect(periodHours(6 * 3600)).toBe("6");
    expect(periodHours(24 * 3600)).toBe("24");
    expect(periodHours(5400)).toBe("1.5");
    expect(periodHours(4500)).toBe("1.25");
  });
});
