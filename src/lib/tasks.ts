import { invoke } from "@tauri-apps/api/core";

import { toCommandError, type WorkStatus } from "@/lib/acquisition";

/**
 * Task-center bindings (T 2.7, J2 step 5): typed wrappers over the
 * `/tasks` IPC — the run-row query trio and the retry/cancel action
 * pair. Mirrors the module-per-concern pattern of
 * `src/lib/acquisition.ts` / `src/lib/library.ts`: pages import typed
 * functions and domain shapes, never raw `invoke` calls. The DTOs
 * mirror the Rust serde shapes field for field (`ui::tasks`).
 */

/** One run row's statistics — the J2 step-5 counters. */
export interface TaskRunStats {
  /** Items discovered for the run. */
  discovered: number;
  /** Items that ended `succeeded` (completed). */
  completed: number;
  /** Items that ended `skipped` (the dedup bucket). */
  skipped: number;
  /** Items that ended `failed` (the retryable bucket). */
  failed: number;
  /** Items that ended `rejected` (the final bucket). */
  rejected: number;
  /** Total retry backjumps inside the run. */
  retries: number;
}

/** One run row of the task center (J2 step 5's run row). */
export interface TaskRunRow {
  run_id: number;
  task_id: number;
  /** The row's display name (the seeded chain: name → reference → url). */
  title: string;
  /** The task's target kind code — the mode badge; `null` for an unresolved task. */
  mode: string | null;
  /** The task's platform id, when resolved. */
  platform: string | null;
  /** The account the task is bound to (T 3.4, FR-AC-07), when one is —
   * the row's bound-account chip keys on it. */
  account_id: string | null;
  /** The run's state code (`queued` / `running` / `finishing` / the four terminals). */
  state: string;
  stats: TaskRunStats;
  /** The live phase from the hub (the current action), when retained; `null` for aged-out history. */
  live: WorkStatus | null;
  /** The terminal failure reason (`errors.<code>`), for judged runs. */
  failure_code: string | null;
  /** Queue time (RFC 3339, UTC). */
  queued_at: string;
  /** Execution start time, once the run left the queue. */
  started_at: string | null;
  /** Terminal time, once judged. */
  finished_at: string | null;
}

/** One item row of a run's expanded detail (the retry surface). */
export interface TaskItem {
  item_id: number;
  run_id: number;
  platform: string;
  work_id: string;
  /** The item's state code (task-model §3.3's spelling). */
  state: string;
  /** Retry backjumps so far (the budget: 3). */
  attempt_count: number;
  /** The failure reason (`errors.<code>`) while failed/rejected. */
  failure_code: string | null;
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// ---------------------------------------------------------------------------
// DTO normalizers (defensive against serde drift — work_id ?? "")
// ---------------------------------------------------------------------------

/** Normalizes a raw TaskItem — `work_id ?? ""` prevents render-time TypeError on .slice(). */
function normalizeTaskItem(item: unknown): TaskItem {
  const i = (item ?? {}) as Partial<TaskItem>;
  return {
    item_id: typeof i.item_id === "number" ? i.item_id : 0,
    run_id: typeof i.run_id === "number" ? i.run_id : 0,
    platform: typeof i.platform === "string" ? i.platform : "",
    work_id: typeof i.work_id === "string" ? i.work_id : "",
    state: typeof i.state === "string" ? i.state : "pending",
    attempt_count: typeof i.attempt_count === "number" ? i.attempt_count : 0,
    failure_code: i.failure_code ?? null,
  };
}

/**
 * Normalizes a raw TaskRunStats — every counter is a `typeof number`
 * guard so a null/undefined `stats` object (serde drift) never throws
 * at the render-time `.discovered` dereference in tasks-center.tsx.
 */
export function normalizeTaskRunStats(stats: unknown): TaskRunStats {
  const s = (stats ?? {}) as Partial<TaskRunStats>;
  return {
    discovered: typeof s.discovered === "number" ? s.discovered : 0,
    completed: typeof s.completed === "number" ? s.completed : 0,
    skipped: typeof s.skipped === "number" ? s.skipped : 0,
    failed: typeof s.failed === "number" ? s.failed : 0,
    rejected: typeof s.rejected === "number" ? s.rejected : 0,
    retries: typeof s.retries === "number" ? s.retries : 0,
  };
}

/**
 * Normalizes a raw TaskRunRow — recursively normalizes `stats` (6
 * counters, each `typeof number` guarded) and degrades `live` to
 * `null` when it is not a well-formed phase object. Applied in
 * `listTaskRuns` and `getTaskRun` so the page never receives a row
 * whose `.stats` is null/undefined (the render-time TypeError source).
 */
export function normalizeTaskRunRow(row: unknown): TaskRunRow {
  const r = (row ?? {}) as Partial<TaskRunRow>;
  const live = r.live;
  return {
    run_id: typeof r.run_id === "number" ? r.run_id : 0,
    task_id: typeof r.task_id === "number" ? r.task_id : 0,
    title: typeof r.title === "string" ? r.title : "",
    mode: r.mode ?? null,
    platform: r.platform ?? null,
    account_id: r.account_id ?? null,
    state: typeof r.state === "string" ? r.state : "queued",
    stats: normalizeTaskRunStats(r.stats),
    live:
      live !== null && typeof live === "object" && typeof (live as { phase?: unknown }).phase === "string"
        ? (live as WorkStatus)
        : null,
    failure_code: r.failure_code ?? null,
    queued_at: typeof r.queued_at === "string" ? r.queued_at : "",
    started_at: r.started_at ?? null,
    finished_at: r.finished_at ?? null,
  };
}

/**
 * Lists the task center's run rows: every run, newest first, joined
 * with its task's display facts and the hub's live phase. The page
 * partitions them into the active and history sections.
 */
export async function listTaskRuns(): Promise<TaskRunRow[]> {
  if (!hasTauriBridge()) return [];
  try {
    const rows = await invoke<TaskRunRow[]>("list_task_runs");
    return rows.map(normalizeTaskRunRow);
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * One run's fresh row (the event bridge's single-row refresh — the
 * `run_progress` snapshot's run re-read through the store so the
 * counters and state land with the phase). `null` for an unknown id.
 */
export async function getTaskRun(runId: number): Promise<TaskRunRow | null> {
  if (!hasTauriBridge()) return null;
  try {
    const row = await invoke<TaskRunRow | null>("get_task_run", { runId });
    return row === null ? null : normalizeTaskRunRow(row);
  } catch (error) {
    throw toCommandError(error);
  }
}

/** One run's items (the expanded row's detail): discovery order. */
export async function taskRunItems(runId: number): Promise<TaskItem[]> {
  if (!hasTauriBridge()) return [];
  try {
    const items = await invoke<TaskItem[]>("task_run_items", { runId });
    return items.map(normalizeTaskItem);
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Retries one failed item inside its original run (FR-SC-01-A2: the
 * retry never creates a new run). Resolves with the reopened run's
 * id. Rejects with `task_state_changed` when the action no longer
 * applies.
 */
export async function retryTaskItem(itemId: number): Promise<number> {
  try {
    return await invoke<number>("retry_task_item", { itemId });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Cancels one run (§3.2: `running → cancelled` — the only cancel
 * edge). Rejects with `task_state_changed` for a queued run (it
 * cancels at running, not before) or a terminal one.
 */
export async function cancelTaskRun(runId: number): Promise<void> {
  try {
    await invoke("cancel_task_run", { runId });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Rebinds one task onto another account (T 3.4, FR-AC-07-H1): the
 * new binding's session must be active — rejects with `login_expired`
 * otherwise (the row prompts the re-login). The task's next run
 * executes with the new account; other tasks are untouched.
 */
export async function bindTaskAccount(taskId: number, accountId: string): Promise<void> {
  try {
    await invoke("bind_task_account", { taskId, accountId });
  } catch (error) {
    throw toCommandError(error);
  }
}
