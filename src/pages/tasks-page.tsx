import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";
import { ClipboardPasteIcon, LoaderCircleIcon, XIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import { TasksCenter } from "@/components/tasks-center";
import { onRunProgress } from "@/lib/acquisition";
import { listAccounts, type AccountRecord } from "@/lib/accounts";
import {
  bindTaskAccount,
  cancelTaskRun,
  getTaskRun,
  listTaskRuns,
  retryTaskItem,
  taskRunItems,
  type TaskItem,
} from "@/lib/tasks";
import {
  initialTasksState,
  isTasksEmpty,
  shouldTick,
  tasksReducer,
  type TasksState,
} from "@/lib/tasks-state";

/**
 * The `/tasks` page (T 2.7, J2 step 5): the task center's wiring —
 * the initial listing, the FB-01 event bridge, the retry/cancel
 * actions, and the 1s countdown tick. The rows render through
 * `components/tasks-center.tsx`; the behavior lives in the pure
 * reducer (`src/lib/tasks-state.ts`) — this page owns only IPC and
 * events.
 *
 * The FB-01 bridge (feedback §1.3 — the ≥100ms merge for the task
 * center, documented in the delivery report): the engine's
 * `run_progress` snapshots are the change signal (byte progress
 * already arrives engine-throttled; discrete state changes arrive as
 * they happen — both cumulative), and this page re-reads exactly the
 * touched runs' rows from the store at most once per 100ms window
 * (leading edge immediate, the window's later events coalesced into
 * one trailing refresh) — the store re-query is the real cost the
 * throttle bounds.
 */

/** The FB-01 merge window (feedback §1.3: ≥100ms). */
const REFRESH_MERGE_MS = 100;

export function TasksPage() {
  const { t } = useTranslation();
  const location = useLocation();
  const [state, dispatch] = useReducer(tasksReducer, undefined, initialTasksState);
  // T 3.5 (J7 step 4's light notice): the one-shot "Created N tasks" notice —
  // the accounts page's following-selection create navigates here with
  // the count as router state; the notice renders once and its dismiss
  // (or any navigation) clears it.
  const followingCreated =
    (location.state as { followingCreated?: number } | null)?.followingCreated ?? 0;
  const [noticeDismissed, setNoticeDismissed] = useState(false);
  const showCreatedNotice = followingCreated > 0 && !noticeDismissed;
  // T 3.4 (FR-AC-07 view/rebind): the account-label lookup the bound
  // rows' chips render from, fetched once on mount — the binding ids
  // live on the task rows (the data face), the labels here.
  const [accounts, setAccounts] = useReducer(
    (_: AccountRecord[] | null, next: AccountRecord[]) => next,
    null,
  );

  // The latest state for the event-driven callbacks — read only inside
  // callbacks (the bridge's refreshes race the reducer freely).
  const stateRef = useRef<TasksState>(state);
  stateRef.current = state;
  const pendingRuns = useRef<Set<number>>(new Set());
  const mergeTimer = useRef<number | null>(null);

  // — the initial listing —
  useEffect(() => {
    let disposed = false;
    listTaskRuns()
      .then((rows) => {
        if (!disposed) dispatch({ type: "loaded", rows });
      })
      .catch((error: { code?: string }) => {
        if (!disposed) dispatch({ type: "load-failed", code: error.code ?? "network" });
      });
    return () => {
      disposed = true;
    };
  }, []);

  // — the FB-01 event bridge: run_progress → the touched runs' single-row
  //    refreshes, ≥100ms-merged —
  useEffect(() => {
    listAccounts()
      .then(setAccounts)
      .catch(() => setAccounts([]));
  }, []);

  // The rebind lane (T 3.4, FR-AC-07-H1): one task's row write through
  // the IPC command; a refusal lands the row's inline notice (the
  // login_expired copy prompts the re-login), a landing refreshes the
  // rows so the chip follows.
  // The chip's label lookup + the rebind choices (the active accounts
  // only — H1's new-binding gate refuses anything else server-side).
  const boundAccountOf = useCallback(
    (accountId: string) => accounts?.find((row) => row.account_id === accountId)?.label ?? null,
    [accounts],
  );
  const rebindChoices = (accounts ?? [])
    .filter((account) => account.status === "active")
    .map((account) => ({ account_id: account.account_id, label: account.label }));

  const handleRebind = useCallback((taskId: number, accountId: string, runId: number) => {
    bindTaskAccount(taskId, accountId)
      .then(() => {
        dispatch({ type: "rebind-settled", run_id: runId, code: null });
        listTaskRuns()
          .then((rows) => dispatch({ type: "loaded", rows }))
          .catch(() => undefined);
      })
      .catch((error) => {
        dispatch({
          type: "rebind-settled",
          run_id: runId,
          code: (error as { code: string }).code,
        });
      });
  }, []);

  const refreshRun = useCallback((runId: number) => {
    getTaskRun(runId)
      .then((row) => {
        if (row) dispatch({ type: "row-updated", row });
      })
      .catch(() => {
        /* a failed refresh is not surfaced: the next event retries it */
      });
    // The expanded row's items refresh with it (the retry surface's
    // counters and states).
    if (stateRef.current.expanded === runId) {
      taskRunItems(runId)
        .then((items) => dispatch({ type: "items-loaded", run_id: runId, items }))
        .catch(() => {
          /* the item detail keeps its cached copy */
        });
    }
  }, []);

  useEffect(() => {
    const promise = onRunProgress((snapshot) => {
      pendingRuns.current.add(snapshot.run_id);
      if (mergeTimer.current !== null) return;
      // The leading edge: refresh now, then coalesce the window's later
      // events into one trailing refresh (FB-01's ≥100ms merge).
      const runs = [...pendingRuns.current];
      pendingRuns.current.clear();
      for (const runId of runs) refreshRun(runId);
      mergeTimer.current = window.setTimeout(() => {
        mergeTimer.current = null;
        const trailing = [...pendingRuns.current];
        pendingRuns.current.clear();
        for (const runId of trailing) refreshRun(runId);
      }, REFRESH_MERGE_MS);
    });
    return () => {
      if (mergeTimer.current !== null) window.clearTimeout(mergeTimer.current);
      void promise.then((unlisten) => unlisten());
    };
  }, [refreshRun]);

  // — the 1s tick (the shared clock: the J2-E local countdowns and the
  //    running rows' duration — no events, T 2.3's design). The lifecycle is
  //    the pure `shouldTick`: any active row (a downloading run's
  //    duration renders from the wall clock — a row-updated event alone
  //    does not move it) or any backing-off anchor; an all-terminal
  //    list with no anchors stops the timer (no resident timer for an
  //    idle surface).
  const ticking = shouldTick(state);
  useEffect(() => {
    if (!ticking) return;
    const timer = window.setInterval(() => dispatch({ type: "tick" }), 1000);
    return () => window.clearInterval(timer);
  }, [ticking]);

  // — the actions —
  const handleExpand = useCallback((runId: number) => {
    const expanded = stateRef.current.expanded;
    dispatch({ type: "expand-toggled", run_id: runId });
    if (expanded === runId) return;
    taskRunItems(runId)
      .then((items) => dispatch({ type: "items-loaded", run_id: runId, items }))
      .catch(() => dispatch({ type: "items-failed" }));
  }, []);

  const handleCancel = useCallback(
    (runId: number) => {
      dispatch({ type: "cancel-submitted", run_id: runId });
      cancelTaskRun(runId)
        .then(() => dispatch({ type: "cancel-settled", run_id: runId, code: null }))
        .catch((error: { code?: string }) => {
          dispatch({ type: "cancel-settled", run_id: runId, code: error.code ?? "network" });
          // The state moved under the click: re-read the row so the
          // surface shows what the run actually became (the inline
          // notice rides beside it).
          refreshRun(runId);
        });
    },
    [refreshRun],
  );

  const handleRetry = useCallback(
    (item: TaskItem) => {
      dispatch({ type: "retry-submitted", item_id: item.item_id, run_id: item.run_id });
      retryTaskItem(item.item_id)
        .then(() => {
          dispatch({ type: "retry-settled", item_id: item.item_id });
          refreshRun(item.run_id);
        })
        .catch((error: { code?: string }) => {
          dispatch({
            type: "retry-refused",
            item_id: item.item_id,
            run_id: item.run_id,
            code: error.code ?? "network",
          });
          refreshRun(item.run_id);
        });
    },
    [refreshRun],
  );

  const retryLoad = useCallback(() => {
    listTaskRuns()
      .then((rows) => dispatch({ type: "loaded", rows }))
      .catch((error: { code?: string }) => {
        dispatch({ type: "load-failed", code: error.code ?? "network" });
      });
  }, []);

  return (
    <section className="flex h-full flex-col gap-3 p-6">
      <div className="flex items-baseline justify-between gap-3">
        <h1 className="text-xl font-semibold tracking-tight">{t("pages.tasks.title")}</h1>
        <p className="text-muted-foreground hidden text-xs md:block">
          {t("pages.tasks.description")}
        </p>
      </div>

      {/* T 3.5 (J7 step 4): the light creation notice — "Created N
          tasks", dismissible, gone with the next navigation (the state
          rides the history entry, not the page). */}
      {showCreatedNotice ? (
        <div
          className="border-border bg-secondary/40 flex items-center gap-2 rounded-md border p-2 text-sm"
          role="status"
          data-following-created={followingCreated}
        >
          <span className="min-w-0 flex-1">
            {t("accounts.following.created_notice", { count: followingCreated })}
          </span>
          <button
            type="button"
            aria-label={t("actions.close")}
            onClick={() => setNoticeDismissed(true)}
            className="text-muted-foreground hover:text-foreground rounded p-1"
          >
            <XIcon className="size-3.5" aria-hidden />
          </button>
        </div>
      ) : null}

      {state.status === "loading" ? (
        <div
          className="text-muted-foreground flex flex-1 items-center justify-center gap-2 text-sm"
          role="status"
          aria-label={t("tasks.items.loading")}
        >
          <LoaderCircleIcon className="size-5 animate-spin" aria-hidden="true" />
          {t("tasks.items.loading")}
        </div>
      ) : null}

      {state.status === "error" ? (
        <div className="text-destructive flex items-center gap-3 text-sm" role="alert">
          <span>{t("tasks.load_failed")}</span>
          <AppButton variant="outline" size="sm" onClick={retryLoad}>
            {t("tasks.retry_load")}
          </AppButton>
        </div>
      ) : null}

      {isTasksEmpty(state) ? <TasksEmptyState /> : null}

      {state.status === "ready" && state.rows.length > 0 ? (
        <TasksCenter
          state={state}
          onExpand={handleExpand}
          onCancel={handleCancel}
          onRetry={handleRetry}
          boundAccount={boundAccountOf}
          rebindChoices={rebindChoices}
          onRebind={handleRebind}
        />
      ) : null}
    </section>
  );
}

/**
 * The empty state (feedback §3's task-page row): one guidance line and
 * the button that focuses the smart bar — it navigates to the library
 * with `?focus=bar`, whose mount effect focuses the input (the smart
 * bar is the library page's resident surface).
 */
function TasksEmptyState() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  return (
    <div
      className="bg-secondary/40 flex flex-1 flex-col items-center justify-center gap-3 rounded-lg border border-dashed p-8"
      data-tasks-empty="true"
    >
      <p className="text-sm font-medium">{t("tasks.empty.title")}</p>
      <AppButton
        data-tasks-empty-action="true"
        variant="outline"
        size="sm"
        onClick={() => navigate("/?focus=bar")}
      >
        <ClipboardPasteIcon className="size-4" aria-hidden="true" />
        {t("tasks.empty.action")}
      </AppButton>
    </div>
  );
}
