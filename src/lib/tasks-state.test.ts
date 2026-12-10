import { describe, expect, it } from "vitest";

import type { TaskItem, TaskRunRow } from "@/lib/tasks";
import {
  actionCopy,
  backingOffRemaining,
  canCancel,
  canRetryItem,
  formatCountdown,
  initialTasksState,
  isActiveRow,
  isCancelDisabledHint,
  isRetryDisabledHint,
  isTasksEmpty,
  partitionRows,
  queueWaitSeconds,
  runDurationSeconds,
  shouldTick,
  tasksReducer,
  zeroProgressNote,
  ZERO_PROGRESS_HINT_AFTER_SECS,
  type TasksState,
} from "@/lib/tasks-state";

// The L3 scenario suite for the task center (T 2.7 test strategy):
// fixture run/item matrices drive the pure reducer — every J2 step-5
// surface and the review items' regressions pinned as events in → UI
// state out. The journey files (`journey-state*.test.ts`) are the J1/J2
// guards; this file grows the task center beside them.

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/** A run row fixture with the J2 step-5 spread. */
function runRow(overrides: Partial<TaskRunRow> = {}): TaskRunRow {
  return {
    run_id: 1,
    task_id: 10,
    title: "Sample author",
    mode: "author_posts",
    platform: "douyin",
    account_id: null,
    state: "running",
    stats: {
      discovered: 12,
      completed: 7,
      skipped: 2,
      failed: 2,
      rejected: 1,
      retries: 0,
    },
    live: { phase: "fetching" },
    failure_code: null,
    queued_at: "2026-12-04T12:00:00Z",
    started_at: "2026-12-04T12:00:05Z",
    finished_at: null,
    ...overrides,
  };
}

/** An item fixture. */
function item(overrides: Partial<TaskItem> = {}): TaskItem {
  return {
    item_id: 101,
    run_id: 1,
    platform: "douyin",
    work_id: "7300000000000000000",
    state: "failed",
    attempt_count: 1,
    failure_code: "network",
    ...overrides,
  };
}

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: Parameters<typeof tasksReducer>[1][]): TasksState {
  return events.reduce(tasksReducer, initialTasksState());
}

// ---------------------------------------------------------------------------
// J2 step 5 — the rows, the partitions, the counters
// ---------------------------------------------------------------------------

describe("J2 step 5: the listing loads and partitions", () => {
  it("loads ready with the rows, newest first as delivered", () => {
    const rows = [runRow({ run_id: 5 }), runRow({ run_id: 2 }), runRow({ run_id: 1 })];
    const final = drive([{ type: "loaded", rows }]);
    expect(final.status).toBe("ready");
    expect(final.rows.map((row) => row.run_id)).toEqual([5, 2, 1]);
  });

  it("partitions active (queued/running/finishing) from the terminal history", () => {
    const final = drive([
      {
        type: "loaded",
        rows: [
          runRow({ run_id: 3, state: "running" }),
          runRow({ run_id: 2, state: "queued" }),
          runRow({ run_id: 1, state: "succeeded" }),
          runRow({ run_id: 0, state: "partial" }),
        ],
      },
    ]);
    const { active, history } = partitionRows(final.rows);
    expect(active.map((row) => row.run_id)).toEqual([3, 2]);
    expect(history.map((row) => row.run_id)).toEqual([1, 0]);
    expect(isActiveRow(runRow({ state: "finishing" }))).toBe(true);
    expect(isActiveRow(runRow({ state: "cancelled" }))).toBe(false);
  });

  it("the empty state is the no-rows ready surface (not the loading one)", () => {
    const loading = initialTasksState();
    expect(isTasksEmpty(loading)).toBe(false);
    const empty = drive([{ type: "loaded", rows: [] }]);
    expect(isTasksEmpty(empty)).toBe(true);
    const loaded = drive([{ type: "loaded", rows: [runRow()] }]);
    expect(isTasksEmpty(loaded)).toBe(false);
  });

  it("a failed load lands the error status with its code", () => {
    const final = drive([{ type: "load-failed", code: "disk_error" }]);
    expect(final.status).toBe("error");
    expect(final.load_error).toBe("disk_error");
  });
});

// ---------------------------------------------------------------------------
// IA-03 — the partial update (row identity)
// ---------------------------------------------------------------------------

describe("the login-expiry marker (T 3.3 / ACC-02, the task-center half)", () => {
  it("a login_expired run row flows through loaded and row updates with its code intact", () => {
    // FR-AC-06-H1's row half: the failed run carries the
    // `login_expired` reason the row renders from (errors.login_expired
    // — the expired-session copy, never a modal); the code must survive
    // the row-level partial updates the event bridge pushes.
    const blocked = runRow({
      run_id: 3,
      state: "failed",
      failure_code: "login_expired",
      stats: { discovered: 4, completed: 2, skipped: 0, failed: 0, rejected: 0, retries: 0 },
      live: null,
      finished_at: "2026-12-04T12:00:40Z",
    });
    const state = drive([{ type: "loaded", rows: [blocked] }]);
    expect(state.rows[0].failure_code).toBe("login_expired");

    // A row-level refresh (the event bridge's single-row update) keeps
    // every other row's identity — the marker rides the row it failed on.
    const updated = runRow({
      run_id: 3,
      state: "failed",
      failure_code: "login_expired",
      stats: { discovered: 4, completed: 2, skipped: 0, failed: 0, rejected: 0, retries: 0 },
      live: null,
      finished_at: "2026-12-04T12:00:41Z",
    });
    const next = tasksReducer(state, { type: "row-updated", row: updated });
    expect(next.rows[0].failure_code).toBe("login_expired");
    expect(next.rows[0]).not.toBe(state.rows[0]);
  });
});

describe("IA-03: row updates are row-level (the partial-update contract)", () => {
  it("a row-updated event replaces exactly one row object; the others keep identity", () => {
    // Delivered newest-first (the IPC's order).
    const rows = [
      runRow({ run_id: 3, state: "running" }),
      runRow({ run_id: 2, state: "running" }),
      runRow({ run_id: 1, state: "succeeded" }),
    ];
    const before = drive([{ type: "loaded", rows }]);
    const after = tasksReducer(before, {
      type: "row-updated",
      row: runRow({
        run_id: 2,
        state: "running",
        stats: { discovered: 20, completed: 18, skipped: 2, failed: 0, rejected: 0, retries: 0 },
      }),
    });
    expect(after.rows[0]).toBe(before.rows[0]);
    expect(after.rows[1]).not.toBe(before.rows[1]);
    expect(after.rows[2]).toBe(before.rows[2]);
    expect(after.rows[1].stats.discovered).toBe(20);
  });

  it("1000 rows update one row without touching the other 999 identities", () => {
    // Delivered newest-first (the IPC's order): index 0 is run 1000.
    const rows = Array.from({ length: 1000 }, (_, index) =>
      runRow({ run_id: 1000 - index, state: "succeeded", title: `Author ${index}` }),
    );
    const before = drive([{ type: "loaded", rows }]);
    const after = tasksReducer(before, {
      type: "row-updated",
      row: runRow({ run_id: 500, state: "succeeded", title: "Renamed" }),
    });
    let changed = 0;
    for (let index = 0; index < 1000; index += 1) {
      if (after.rows[index] !== before.rows[index]) changed += 1;
    }
    expect(changed).toBe(1);
    // The order is preserved (descending: run 500 sits at index 500).
    expect(after.rows[500].run_id).toBe(500);
    expect(after.rows[500].title).toBe("Renamed");
  });

  it("a row for an unknown run appends (a fresh run's first refresh) and re-sorts newest-first", () => {
    const before = drive([
      { type: "loaded", rows: [runRow({ run_id: 7 }), runRow({ run_id: 3 })] },
    ]);
    const after = tasksReducer(before, {
      type: "row-updated",
      row: runRow({ run_id: 9, state: "queued", live: { phase: "pending" } }),
    });
    expect(after.rows.map((row) => row.run_id)).toEqual([9, 7, 3]);
  });
});

// ---------------------------------------------------------------------------
// J2-E — the backing-off countdown (local, no events)
// ---------------------------------------------------------------------------

describe("J2-E: the backing-off countdown anchors and ticks locally", () => {
  it("a backing_off live phase anchors {remaining_secs, since}", () => {
    const final = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 4,
            live: { phase: "backing_off", platform: "douyin", remaining_secs: 95 },
          }),
        ],
      },
    ]);
    expect(final.backing_off[4]).toEqual({ remaining_secs: 95, since: expect.any(Number) });
  });

  it("the countdown decrements with wall time and floors at zero", () => {
    const base = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 4,
            live: { phase: "backing_off", platform: "douyin", remaining_secs: 45 },
          }),
        ],
      },
    ]);
    const anchor = base.backing_off[4]!;
    expect(backingOffRemaining(base, 4, anchor.since)).toBe(45);
    expect(backingOffRemaining(base, 4, anchor.since + 10_000)).toBe(35);
    expect(backingOffRemaining(base, 4, anchor.since + 60_000)).toBe(0);
    expect(backingOffRemaining(base, 4, anchor.since + 120_000)).toBe(0);
    expect(backingOffRemaining(base, 999, anchor.since)).toBe(null);
  });

  it("a fresh anchor replaces a different wait; the same wait does not re-anchor", () => {
    let state = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 4,
            live: { phase: "backing_off", platform: "douyin", remaining_secs: 45 },
          }),
        ],
      },
    ]);
    const first = state.backing_off[4]!;
    // The same wait re-published (a refresh re-read): the anchor stands.
    state = tasksReducer(state, {
      type: "row-updated",
      row: runRow({
        run_id: 4,
        live: { phase: "backing_off", platform: "douyin", remaining_secs: 45 },
      }),
    });
    expect(state.backing_off[4]).toBe(first);
    // A different wait (the next backoff rung): the anchor resets.
    state = tasksReducer(state, {
      type: "row-updated",
      row: runRow({
        run_id: 4,
        live: { phase: "backing_off", platform: "douyin", remaining_secs: 90 },
      }),
    });
    expect(state.backing_off[4]).not.toBe(first);
    expect(state.backing_off[4]!.remaining_secs).toBe(90);
  });

  it("leaving the backoff phase clears the anchor", () => {
    let state = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 4,
            live: { phase: "backing_off", platform: "douyin", remaining_secs: 45 },
          }),
        ],
      },
    ]);
    expect(state.backing_off[4]).toBeDefined();
    state = tasksReducer(state, {
      type: "row-updated",
      row: runRow({ run_id: 4, live: { phase: "fetching" } }),
    });
    expect(state.backing_off[4]).toBeUndefined();
  });

  it("the tick event bumps the revision (the countdown re-render's trigger)", () => {
    const before = drive([{ type: "loaded", rows: [runRow()] }]);
    const after = tasksReducer(before, { type: "tick" });
    expect(after.tick).toBe(before.tick + 1);
  });

  it("the countdown formats as mm:ss", () => {
    expect(formatCountdown(0)).toBe("00:00");
    expect(formatCountdown(5)).toBe("00:05");
    expect(formatCountdown(45)).toBe("00:45");
    expect(formatCountdown(95)).toBe("01:35");
    expect(formatCountdown(600)).toBe("10:00");
  });
});

// ---------------------------------------------------------------------------
// The cancel UX (including the queued-run rejection's presentation)
// ---------------------------------------------------------------------------

describe("cancel: busy, success, and the readable refusal", () => {
  it("the submitted event arms the busy face; settling clears it", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "cancel-submitted", run_id: 2 });
    expect(state.canceling).toEqual([2]);
    state = tasksReducer(state, { type: "cancel-settled", run_id: 2, code: null });
    expect(state.canceling).toEqual([]);
    expect(state.action_error).toBeNull();
  });

  it("a refused cancel lands the inline action error on its row", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "cancel-submitted", run_id: 2 });
    state = tasksReducer(state, { type: "cancel-settled", run_id: 2, code: "task_state_changed" });
    expect(state.canceling).toEqual([]);
    expect(state.action_error).toEqual({ run_id: 2, code: "task_state_changed" });
    state = tasksReducer(state, { type: "action-error-dismissed" });
    expect(state.action_error).toBeNull();
  });

  it("the enabled/disabled gates: running cancels, queued is the hint, terminal hides", () => {
    expect(canCancel(runRow({ state: "running" }))).toBe(true);
    expect(canCancel(runRow({ state: "queued" }))).toBe(false);
    expect(canCancel(runRow({ state: "finishing" }))).toBe(false);
    expect(canCancel(runRow({ state: "succeeded" }))).toBe(false);
    expect(isCancelDisabledHint(runRow({ state: "queued" }))).toBe(true);
    expect(isCancelDisabledHint(runRow({ state: "running" }))).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// The item retry (FR-SC-01-A2's surface)
// ---------------------------------------------------------------------------

describe("retry: busy, success, and the exhausted budget", () => {
  it("the submitted event arms the item's busy face; settling clears it", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "retry-submitted", item_id: 101, run_id: 2 });
    expect(state.retrying).toEqual([101]);
    state = tasksReducer(state, { type: "retry-settled", item_id: 101 });
    expect(state.retrying).toEqual([]);
    expect(state.action_error).toBeNull();
  });

  it("a refused retry lands the inline error and clears the busy face", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "retry-submitted", item_id: 101, run_id: 2 });
    state = tasksReducer(state, {
      type: "retry-refused",
      item_id: 101,
      run_id: 2,
      code: "task_state_changed",
    });
    expect(state.retrying).toEqual([]);
    expect(state.action_error).toEqual({ run_id: 2, code: "task_state_changed" });
  });

  it("the retry gates: failed retries while the budget lasts; exhausted and rejected never", () => {
    expect(canRetryItem(item({ state: "failed", attempt_count: 0 }))).toBe(true);
    expect(canRetryItem(item({ state: "failed", attempt_count: 2 }))).toBe(true);
    expect(canRetryItem(item({ state: "failed", attempt_count: 3 }))).toBe(false);
    expect(isRetryDisabledHint(item({ state: "failed", attempt_count: 3 }))).toBe(true);
    expect(canRetryItem(item({ state: "rejected" }))).toBe(false);
    expect(canRetryItem(item({ state: "succeeded" }))).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// The expanded item detail
// ---------------------------------------------------------------------------

describe("the expanded item detail", () => {
  it("expanding a run asks for its items; collapsing forgets the expansion", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "expand-toggled", run_id: 2 });
    expect(state.expanded).toBe(2);
    expect(state.items_loading).toBe(true);
    state = tasksReducer(state, {
      type: "items-loaded",
      run_id: 2,
      items: [
        item({ run_id: 2 }),
        item({ item_id: 102, run_id: 2, state: "succeeded", failure_code: null }),
      ],
    });
    expect(state.items_loading).toBe(false);
    expect(state.items[2]).toHaveLength(2);
    state = tasksReducer(state, { type: "expand-toggled", run_id: 2 });
    expect(state.expanded).toBeNull();
  });

  it("a failed items query clears the busy face (the retry affordance's state)", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2 })] }]);
    state = tasksReducer(state, { type: "expand-toggled", run_id: 2 });
    state = tasksReducer(state, { type: "items-failed" });
    expect(state.items_loading).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// The duration caliber (review item 2)
// ---------------------------------------------------------------------------

describe("the run duration caliber (the T 2.4 sweep-moment convention)", () => {
  it("running: started_at → now; terminal: started_at → finished_at", () => {
    const now = Date.parse("2026-12-04T12:02:00Z");
    const running = runRow({ started_at: "2026-12-04T12:00:00Z", finished_at: null });
    expect(runDurationSeconds(running, now)).toBe(120);
    const done = runRow({
      started_at: "2026-12-04T12:00:00Z",
      finished_at: "2026-12-04T12:01:30Z",
    });
    expect(runDurationSeconds(done, now)).toBe(90);
  });

  it("a queued run has no duration (no execution window yet)", () => {
    const now = Date.parse("2026-12-04T12:02:00Z");
    expect(runDurationSeconds(runRow({ state: "queued", started_at: null }), now)).toBeNull();
  });

  it("a swept queued run's stamps agree (the sweep-moment clock): duration 0", () => {
    const now = Date.parse("2026-12-04T12:02:00Z");
    // T 2.4's sweep stamps both times at the restart moment — the
    // documented convention the UI accepts (no ghost hour).
    const swept = runRow({
      state: "failed",
      failure_code: "interrupted",
      started_at: "2026-12-04T12:01:59Z",
      finished_at: "2026-12-04T12:01:59Z",
    });
    expect(runDurationSeconds(swept, now)).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// The current-action copy mapping
// ---------------------------------------------------------------------------

describe("the current-action copy (WorkStatus → key + params)", () => {
  it("the live phases map to their keys; downloading and backing_off interpolate", () => {
    expect(actionCopy(runRow({ live: { phase: "pending" } }), null)).toEqual({
      key: "tasks.action.pending",
    });
    expect(actionCopy(runRow({ live: { phase: "parsing" } }), null)).toEqual({
      key: "tasks.action.parsing",
    });
    expect(actionCopy(runRow({ live: { phase: "fetching" } }), null)).toEqual({
      key: "tasks.action.fetching",
    });
    expect(actionCopy(runRow({ live: { phase: "registering" } }), null)).toEqual({
      key: "tasks.action.registering",
    });
    expect(
      actionCopy(
        runRow({
          live: {
            phase: "downloading",
            file: "a.mp4",
            index: 3,
            count: 8,
            downloaded: 10,
            total: 20,
          },
        }),
        null,
      ),
    ).toEqual({ key: "tasks.action.downloading", params: { index: 3, count: 8 } });
    expect(
      actionCopy(
        runRow({ live: { phase: "backing_off", platform: "douyin", remaining_secs: 95 } }),
        95,
      ),
    ).toEqual({ key: "tasks.action.backing_off", params: { time: "01:35" } });
  });

  it("no live phase or a terminal phase answers null (the state badge covers it)", () => {
    expect(actionCopy(runRow({ live: null }), null)).toBeNull();
    expect(actionCopy(runRow({ live: { phase: "done", files: [] } }), null)).toBeNull();
    expect(actionCopy(runRow({ live: { phase: "failed", code: "network" } }), null)).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// The 1s tick's lifecycle (the review minor #1 regression: the running
// row's duration advances with the clock, and an idle list stops it)
// ---------------------------------------------------------------------------

describe("the 1s tick's lifecycle (the shared duration/countdown clock)", () => {
  const START = Date.parse("2026-12-04T12:00:00Z");

  it("ticks while any row is active — the running row's duration advances with the clock", () => {
    const state = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 2,
            state: "running",
            started_at: "2026-12-04T12:00:00Z",
            finished_at: null,
          }),
          runRow({
            run_id: 1,
            state: "succeeded",
            started_at: "2026-12-04T12:00:00Z",
            finished_at: "2026-12-04T12:00:09Z",
          }),
        ],
      },
    ]);
    expect(shouldTick(state)).toBe(true); // "an active row keeps the clock running";
    // A row-updated event alone (the reducer's only other mover) does
    // not advance the duration — the wall clock does, one tick a
    // second: the running row's reading grows, the terminal row's
    // stays frozen on its own window.
    const refreshed = tasksReducer(state, {
      type: "row-updated",
      row: runRow({
        run_id: 2,
        state: "running",
        started_at: "2026-12-04T12:00:00Z",
        finished_at: null,
      }),
    });
    expect(runDurationSeconds(refreshed.rows[0], START + 1000)).toBe(1);
    expect(runDurationSeconds(refreshed.rows[0], START + 61_000)).toBe(61);
    expect(runDurationSeconds(refreshed.rows[1], START + 61_000)).toBe(9); // the terminal window never moves
  });

  it("a queued row ticks too (its window opens when the run starts)", () => {
    const state = drive([
      { type: "loaded", rows: [runRow({ run_id: 3, state: "queued", started_at: null })] },
    ]);
    expect(shouldTick(state)).toBe(true);
    expect(runDurationSeconds(state.rows[0], START)).toBeNull();
  });

  it("a backing-off anchor alone keeps the clock (the J2-E countdown)", () => {
    const state = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 4,
            live: { phase: "backing_off", platform: "douyin", remaining_secs: 45 },
          }),
        ],
      },
    ]);
    expect(shouldTick(state)).toBe(true);
  });

  it("an all-terminal list with no anchors stops the tick (no resident timer)", () => {
    const state = drive([
      {
        type: "loaded",
        rows: [
          runRow({
            run_id: 2,
            state: "succeeded",
            started_at: "2026-12-04T12:00:00Z",
            finished_at: "2026-12-04T12:00:09Z",
          }),
          runRow({
            run_id: 1,
            state: "partial",
            failure_code: "network",
            started_at: "2026-12-04T12:00:00Z",
            finished_at: "2026-12-04T12:00:09Z",
          }),
        ],
      },
    ]);
    expect(shouldTick(state)).toBe(false);
    // The empty list is idle the same way.
    expect(shouldTick(drive([{ type: "loaded", rows: [] }]))).toBe(false);
    expect(shouldTick(initialTasksState())).toBe(false); // "loading is idle too — the rows have not landed";
  });

  it("the last row's terminal transition stops the tick (the anchor clears with it)", () => {
    let state = drive([{ type: "loaded", rows: [runRow({ run_id: 2, state: "running" })] }]);
    expect(shouldTick(state)).toBe(true);
    state = tasksReducer(state, {
      type: "row-updated",
      row: runRow({
        run_id: 2,
        state: "succeeded",
        live: { phase: "done", files: [] },
        started_at: "2026-12-04T12:00:00Z",
        finished_at: "2026-12-04T12:00:09Z",
      }),
    });
    expect(shouldTick(state)).toBe(false); // "terminal + no anchors — the timer releases";
  });
});

// ---------------------------------------------------------------------------
// U13-A1 — UX-R1-10: the 0-progress fallback note's branches
// ---------------------------------------------------------------------------

describe("U13-A1: zeroProgressNote — the 0-progress fallback branches", () => {
  /** A fixed wall clock 4 minutes + 30 seconds past the fixture's queue time. */
  const NOW = Date.parse("2026-12-04T12:04:30Z");

  it("a queued row renders the data-driven queued note (the state machine's own gate signal)", () => {
    // `queued` IS the run state machine's signal: the row sits before the
    // global concurrency gate (TSK-05) — the note explains the zero
    // counters from that signal, plus the queue wait's minutes.
    const note = zeroProgressNote(runRow({ state: "queued", live: null, started_at: null }), NOW);
    expect(note).toEqual({ key: "tasks.zero_progress.queued", minutes: 4 });
  });

  it("a queued row with hostile timestamps still renders the note without a fabricated figure", () => {
    // Missing and unparseable queued_at alike: the state signal stands on
    // its own; the minutes degrade to 0 rather than a Date.parse(NaN).
    expect(
      zeroProgressNote(
        runRow({ state: "queued", live: null, started_at: null, queued_at: "" }),
        NOW,
      ),
    ).toEqual({ key: "tasks.zero_progress.queued", minutes: 0 });
    expect(
      zeroProgressNote(
        runRow({ state: "queued", live: null, started_at: null, queued_at: "not-a-date" }),
        NOW,
      ),
    ).toEqual({ key: "tasks.zero_progress.queued", minutes: 0 });
    // queueWaitSeconds itself stays null on hostile input (no fabricated figure).
    expect(queueWaitSeconds(runRow({ queued_at: "not-a-date" }), NOW)).toBeNull();
    expect(queueWaitSeconds(runRow({ queued_at: "" }), NOW)).toBeNull();
  });

  it("a young 0-discovery running row renders no note (no premature hint)", () => {
    // 179s < the 180s threshold: an ordinary slow-but-alive fetch stays quiet.
    const young = Date.parse("2026-12-04T12:00:05Z") + (ZERO_PROGRESS_HINT_AFTER_SECS - 1) * 1000;
    expect(
      zeroProgressNote(
        runRow({
          live: null,
          stats: { discovered: 0, completed: 0, skipped: 0, failed: 0, rejected: 0, retries: 0 },
        }),
        young,
      ),
    ).toBeNull();
  });

  it("a 0-discovery running row past the threshold renders the neutral waiting note", () => {
    // The boundary itself (exactly 180s) qualifies; the minutes floor from
    // the execution window. No per-run merge signal exists (the TSK-03
    // flag is scheduler process-memory), so the copy stays neutral.
    const boundary = Date.parse("2026-12-04T12:00:05Z") + ZERO_PROGRESS_HINT_AFTER_SECS * 1000;
    expect(
      zeroProgressNote(
        runRow({
          live: null,
          stats: { discovered: 0, completed: 0, skipped: 0, failed: 0, rejected: 0, retries: 0 },
        }),
        boundary,
      ),
    ).toEqual({ key: "tasks.zero_progress.waiting", minutes: 3 });
    const later = Date.parse("2026-12-04T12:00:05Z") + 366_000;
    expect(
      zeroProgressNote(
        runRow({
          live: null,
          stats: { discovered: 0, completed: 0, skipped: 0, failed: 0, rejected: 0, retries: 0 },
        }),
        later,
      ),
    ).toEqual({ key: "tasks.zero_progress.waiting", minutes: 6 });
  });

  it("a running row with any discovery renders no note (progress exists)", () => {
    // Discovered 12 (the fixture default): the counters line already
    // tells the story — even with a live action absent.
    expect(zeroProgressNote(runRow({ live: null }), NOW)).toBeNull();
  });

  it("terminal rows render no note (their own face explains them)", () => {
    const terminalStats = {
      discovered: 0,
      completed: 0,
      skipped: 0,
      failed: 0,
      rejected: 0,
      retries: 0,
    };
    for (const state of ["succeeded", "partial", "failed", "cancelled"]) {
      expect(
        zeroProgressNote(
          runRow({ state, live: null, stats: terminalStats, finished_at: "2026-12-04T12:10:00Z" }),
          NOW,
        ),
      ).toBeNull();
    }
  });

  it("a 0-discovery running row with hostile execution timestamps renders no note", () => {
    // Unparseable started_at: runDurationSeconds is null, and the hint
    // refuses to fabricate a figure — the row keeps the state badge alone.
    expect(
      zeroProgressNote(
        runRow({
          live: null,
          started_at: "not-a-date",
          stats: { discovered: 0, completed: 0, skipped: 0, failed: 0, rejected: 0, retries: 0 },
        }),
        NOW,
      ),
    ).toBeNull();
  });
});
