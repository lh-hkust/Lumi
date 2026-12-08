import { invoke } from "@tauri-apps/api/core";

import { toCommandError } from "@/lib/acquisition";
import { normalizeTaskRunStats, type TaskRunStats } from "@/lib/tasks";

/**
 * Schedules bindings (T 3.8, FR-SC-07 / J5): typed wrappers over the
 * `/schedules` IPC — the listing and run-history queries, the
 * enable/disable and trigger-edit actions, and the J2 card's
 * "save as scheduled task" creation entry. Mirrors the module-per-concern
 * pattern of `src/lib/tasks.ts`: pages import typed functions and
 * domain shapes, never raw `invoke` calls. The DTOs mirror the Rust
 * serde shapes field for field (`ui::schedules`).
 */

/** One schedule row's trigger: the kind code plus its single parameter. */
export interface ScheduleTrigger {
  /** `interval` (TSK-01: ≥ 1h) or `idle` (min_gap). */
  kind: "interval" | "idle";
  /** The interval or the min gap, in seconds. */
  secs: number;
}

/** One row of the `/schedules` listing (J5 step 3's plan-page row). */
export interface ScheduleRow {
  task_id: number;
  /** The row's title (the seeded chain: display name → reference → url). */
  title: string;
  /** The task's resolved target kind code — the target badge; `null` until resolved. */
  mode: string | null;
  /** The task's platform id, when resolved. */
  platform: string | null;
  /** `active` / `disabled` (task-model §3.1). */
  state: "active" | "disabled";
  /** The trigger's kind and parameter — the readable mode renders from it. */
  trigger: ScheduleTrigger;
  /**
   * The scheduler's next-run projection (RFC 3339 UTC). `null` for a
   * disabled task (TSK-04) and while a merged trigger waits on the
   * previous run's terminal (TSK-03); a past stamp on an active task
   * is the idle-window gate hint.
   */
  next_run_at: string | null;
  /** Whether the task currently holds a non-terminal run (the running badge). */
  has_active_run: boolean;
}

/** One run-history row of a schedule (J5 step 4: per-run statistics). */
export interface ScheduleRun {
  run_id: number;
  /** The run's state code (`queued`/`running`/`finishing`/the terminals). */
  state: string;
  stats: TaskRunStats;
  /** The terminal failure reason (`errors.<code>`), for judged runs. */
  failure_code: string | null;
  /** Queue time (RFC 3339, UTC). */
  queued_at: string;
  /** Execution start time, once the run left the queue. */
  started_at: string | null;
  /** Terminal time, once judged. */
  finished_at: string | null;
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// ---------------------------------------------------------------------------
// DTO normalizers (defensive against serde drift — trigger ?? default)
// ---------------------------------------------------------------------------

/** The safe default trigger when the Rust side omits/ nulls it. */
const DEFAULT_TRIGGER: ScheduleTrigger = { kind: "interval", secs: 0 };

/** Normalizes a raw ScheduleRow — `trigger ?? DEFAULT_TRIGGER` prevents render-time TypeError. */
export function normalizeScheduleRow(row: unknown): ScheduleRow {
  const r = (row ?? {}) as Partial<ScheduleRow>;
  const trigger = (r.trigger ?? {}) as Partial<ScheduleTrigger>;
  const kind = trigger.kind === "idle" ? "idle" : trigger.kind === "interval" ? "interval" : DEFAULT_TRIGGER.kind;
  const secs = typeof trigger.secs === "number" ? trigger.secs : DEFAULT_TRIGGER.secs;
  return {
    task_id: typeof r.task_id === "number" ? r.task_id : 0,
    title: typeof r.title === "string" ? r.title : "",
    mode: r.mode ?? null,
    platform: r.platform ?? null,
    state: r.state === "disabled" ? "disabled" : "active",
    trigger: { kind, secs },
    next_run_at: r.next_run_at ?? null,
    has_active_run: r.has_active_run ?? false,
  };
}

/**
 * Normalizes a raw ScheduleRun — `stats` is recursively normalized (6
 * counters, each `typeof number` guarded) and `state` gets a string
 * guard (default `"queued"`) so a serde-drift null/undefined never
 * throws at the render-time `.stats.discovered` dereference in
 * schedules-list.tsx.
 */
export function normalizeScheduleRun(run: unknown): ScheduleRun {
  const r = (run ?? {}) as Partial<ScheduleRun>;
  return {
    run_id: typeof r.run_id === "number" ? r.run_id : 0,
    state: typeof r.state === "string" ? r.state : "queued",
    stats: normalizeTaskRunStats(r.stats),
    failure_code: r.failure_code ?? null,
    queued_at: typeof r.queued_at === "string" ? r.queued_at : "",
    started_at: r.started_at ?? null,
    finished_at: r.finished_at ?? null,
  };
}

/**
 * Lists the schedules page's rows: every scheduled task (interval +
 * idle, both states) with its trigger, next-run projection, and
 * active-run flag.
 */
export async function listSchedules(): Promise<ScheduleRow[]> {
  if (!hasTauriBridge()) return [];
  try {
    const rows = await invoke<ScheduleRow[]>("list_schedules");
    return rows.map(normalizeScheduleRow);
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * One scheduled task's run history (J5 step 4): newest first, each row
 * with its statistics. Rejects with `task_state_changed` when the task
 * vanished under the expand.
 */
export async function scheduleRuns(taskId: number): Promise<ScheduleRun[]> {
  if (!hasTauriBridge()) return [];
  try {
    const runs = await invoke<ScheduleRun[]>("schedule_runs", { taskId });
    return runs.map(normalizeScheduleRun);
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Enables or disables one scheduled task (TSK-04: disabling stops the triggers — an in-flight run
 * finishes). The scheduler re-evaluates at once (the command kicks it),
 * so the stop is immediate.
 */
export async function setScheduleEnabled(taskId: number, enabled: boolean): Promise<void> {
  try {
    await invoke("set_schedule_enabled", { taskId, enabled });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Rewrites one scheduled task's trigger (FR-SC-07-A1): the store
 * validates TSK-01 (a below-1h interval rejects with
 * `invalid_interval`) and clears the stale projection; the kicked
 * scheduler recomputes `next_run_at` under the new trigger at once.
 */
export async function updateSchedule(
  taskId: number,
  triggerKind: "interval" | "idle",
  triggerSecs: number,
): Promise<void> {
  try {
    await invoke("update_schedule", {
      taskId,
      triggerKind,
      triggerSecs,
    });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Saves one listing target as a scheduled task (J5 step 3 — the J2
 * card's "save as scheduled task"): the selected mode rides the task row like
 * the manual create's; `options: null` samples the global defaults at
 * this creation moment. No run spawns in the command — the scheduler's
 * first fire is immediate, so the first run follows the save.
 */
export async function createScheduledTask(
  url: string,
  mode: string,
  options: unknown | null,
  displayName: string | null,
  triggerKind: "interval" | "idle",
  triggerSecs: number,
): Promise<number> {
  try {
    return await invoke<number>("create_scheduled_task", {
      url,
      mode,
      options,
      displayName,
      triggerKind,
      triggerSecs,
    });
  } catch (error) {
    throw toCommandError(error);
  }
}
