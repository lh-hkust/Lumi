import { useCallback, useEffect, useReducer, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { LoaderCircleIcon, PlusIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import { SchedulesActivationBanner, useActivationGate } from "@/components/activation-gate";
import { EditScheduleDialog } from "@/components/edit-schedule-dialog";
import { SchedulesList } from "@/components/schedules-list";
import { onRunProgress } from "@/lib/acquisition";
import { listSchedules, scheduleRuns, setScheduleEnabled, updateSchedule } from "@/lib/schedules";
import {
  initialSchedulesState,
  isSchedulesEmpty,
  schedulesReducer,
  type SchedulesState,
} from "@/lib/schedules-state";

/**
 * The `/schedules` page (T 3.8, FR-SC-07, J5): the scheduled tasks'
 * home — the listing (name / target / mode / next run / the enable/disable
 * switch), the per-task run history, the edit dialog, the J5 "new" entry, and the empty state (feedback §3's plan-page row).
 *
 * The behavior lives in the pure reducer
 * (`src/lib/schedules-state.ts`); this page owns only IPC and events.
 * The change signal is the FB-01 `run_progress` bridge (≥100ms merged
 * full re-read — the schedule list is small by domain, so the merged
 * refresh re-reads the whole listing rather than per-run rows) plus
 * one **settle refresh**: a run's terminal lands before the
 * scheduler's next poll (1s) re-arms the projection, so each event
 * batch also schedules one trailing refresh ~1.5s out — the next-run
 * column converges without a resident timer (no timer for an idle
 * surface).
 */

/** The FB-01 merge window (feedback §1.3: ≥100ms). */
const REFRESH_MERGE_MS = 100;

/** The settle window: one trailing refresh per event batch, landing
 * after the scheduler's 1s poll that follows a run's terminal (the
 * projection re-arm) — also reused as the action-settle refresh. */
const REFRESH_SETTLE_MS = 1500;

export function SchedulesPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [state, dispatch] = useReducer(schedulesReducer, undefined, initialSchedulesState);
  // T 4.6 (FR-SH-09 ACT-04): the scheduler exists only while activation
  // is in force — the banner says so, and the next-run lines read
  // "paused" instead of a time the paused scheduler will not honor.
  const gate = useActivationGate();

  // The latest state for the event-driven callbacks — read only inside
  // callbacks (the bridge's refreshes race the reducer freely).
  const stateRef = useRef<SchedulesState>(state);
  stateRef.current = state;
  const mergeTimer = useRef<number | null>(null);
  const settleTimer = useRef<number | null>(null);

  // — the listing load (the initial mount and every refresh) —
  const refresh = useCallback(() => {
    listSchedules()
      .then((rows) => dispatch({ type: "loaded", rows }))
      .catch((error: { code?: string }) => {
        // A refresh failure only surfaces on the initial load (a
        // loaded page keeps its rows; the next event retries).
        if (stateRef.current.status === "loading") {
          dispatch({ type: "load-failed", code: error.code ?? "network" });
        }
      });
  }, []);

  /** One batch's refresh: now (leading) + the settle trailing edge. */
  const refreshWithSettle = useCallback(() => {
    refresh();
    if (settleTimer.current !== null) window.clearTimeout(settleTimer.current);
    settleTimer.current = window.setTimeout(() => {
      settleTimer.current = null;
      refresh();
    }, REFRESH_SETTLE_MS);
  }, [refresh]);

  useEffect(() => {
    refresh();
  }, [refresh]);

  // — the FB-01 event bridge: run_progress → the merged full re-read.
  //    Any run's movement may move a schedule row (a fire starts the
  //    run the projection follows; a terminal re-arms it one poll
  //    later — the settle refresh catches that hop). —
  useEffect(() => {
    const promise = onRunProgress(() => {
      if (mergeTimer.current !== null) return;
      // Leading edge: refresh now, coalesce the window's later events
      // into one trailing refresh (FB-01's ≥100ms merge).
      refreshWithSettle();
      mergeTimer.current = window.setTimeout(() => {
        mergeTimer.current = null;
        refreshWithSettle();
      }, REFRESH_MERGE_MS);
    });
    return () => {
      if (mergeTimer.current !== null) window.clearTimeout(mergeTimer.current);
      if (settleTimer.current !== null) window.clearTimeout(settleTimer.current);
      void promise.then((unlisten) => unlisten());
    };
  }, [refreshWithSettle]);

  // — the actions —
  const handleToggle = useCallback(
    (taskId: number, enabled: boolean) => {
      dispatch({ type: "toggle-submitted", task_id: taskId });
      setScheduleEnabled(taskId, enabled)
        .then(() => {
          dispatch({ type: "toggle-settled", task_id: taskId, code: null });
          // The kicked scheduler re-evaluates at once; the settle
          // refresh carries the row (and the projection change).
          refreshWithSettle();
        })
        .catch((error: { code?: string }) => {
          dispatch({
            type: "toggle-settled",
            task_id: taskId,
            code: error.code ?? "network",
          });
          refresh();
        });
    },
    [refresh, refreshWithSettle],
  );

  const handleEditSave = useCallback(
    (taskId: number, kind: "interval" | "idle", secs: number) => {
      dispatch({ type: "edit-submitted" });
      updateSchedule(taskId, kind, secs)
        .then(() => {
          dispatch({ type: "edit-settled", code: null });
          // A1's immediacy: the store cleared the stale projection and
          // the kicked scheduler recomputed it — the settle refresh
          // carries the recomputed row.
          refreshWithSettle();
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "edit-settled", code: error.code ?? "network" });
        });
    },
    [refreshWithSettle],
  );

  const handleExpand = useCallback((taskId: number) => {
    const expanded = stateRef.current.expanded;
    dispatch({ type: "expand-toggled", task_id: taskId });
    if (expanded === taskId) return;
    scheduleRuns(taskId)
      .then((runs) => dispatch({ type: "runs-loaded", task_id: taskId, runs }))
      .catch(() => dispatch({ type: "runs-failed" }));
  }, []);

  const editingRow =
    state.editing !== null
      ? (state.rows.find((row) => row.task_id === state.editing) ?? null)
      : null;

  return (
    <section className="flex h-full flex-col gap-3 p-6">
      <div className="flex items-baseline justify-between gap-3">
        <div className="flex items-baseline gap-3">
          <h1 className="text-xl font-semibold tracking-tight">{t("pages.schedules.title")}</h1>
          <p className="text-muted-foreground hidden text-xs md:block">
            {t("pages.schedules.description")}
          </p>
        </div>
        {/* J5's second entry (the plan page's "new"): the paste-link flow is the
            global acquisition entry (IA — the smart bar), so the button
            routes there rather than duplicating a form. */}
        <AppButton size="sm" data-schedules-new="true" onClick={() => navigate("/?focus=bar")}>
          <PlusIcon className="size-4" aria-hidden="true" />
          {t("schedules.new")}
        </AppButton>
      </div>

      {/* T 4.6 (FR-SH-09 ACT-04, A6-5): the non-blocking banner while the
          scheduler is not running — nothing while the status is unknown. */}
      <SchedulesActivationBanner />

      {state.status === "loading" ? (
        <div
          className="text-muted-foreground flex flex-1 items-center justify-center gap-2 text-sm"
          role="status"
          aria-label={t("schedules.loading")}
        >
          <LoaderCircleIcon className="size-5 animate-spin" aria-hidden="true" />
          {t("schedules.loading")}
        </div>
      ) : null}

      {state.status === "error" ? (
        <div className="text-destructive flex items-center gap-3 text-sm" role="alert">
          <span>{t("schedules.load_failed")}</span>
          <AppButton variant="outline" size="sm" onClick={refresh}>
            {t("schedules.retry_load")}
          </AppButton>
        </div>
      ) : null}

      {isSchedulesEmpty(state) ? <SchedulesEmptyState /> : null}

      {state.status === "ready" && state.rows.length > 0 ? (
        <div className="min-h-0 flex-1 overflow-y-auto pr-1" data-schedules-scroll="true">
          <SchedulesList
            state={state}
            now={Date.now()}
            paused={gate.gated}
            onExpand={handleExpand}
            onToggle={handleToggle}
            onEdit={(taskId) => dispatch({ type: "edit-opened", task_id: taskId })}
          />
        </div>
      ) : null}

      {editingRow ? (
        <EditScheduleDialog
          row={editingRow}
          busy={state.edit_busy}
          error={state.edit_error}
          onSave={(kind, secs) => handleEditSave(editingRow.task_id, kind, secs)}
          onClose={() => dispatch({ type: "edit-closed" })}
        />
      ) : null}
    </section>
  );
}

/**
 * The empty state (feedback §3's plan-page row, the spec's own copy):
 * the spec's own copy (schedules.empty.title) + the new button — straight to the
 * paste-link flow (the same route the header's button takes).
 */
function SchedulesEmptyState() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  return (
    <div
      className="bg-secondary/40 flex flex-1 flex-col items-center justify-center gap-3 rounded-lg border border-dashed p-8"
      data-schedules-empty="true"
    >
      <p className="text-sm font-medium">{t("schedules.empty.title")}</p>
      <AppButton
        data-schedules-empty-action="true"
        variant="outline"
        size="sm"
        onClick={() => navigate("/?focus=bar")}
      >
        <PlusIcon className="size-4" aria-hidden="true" />
        {t("schedules.empty.action")}
      </AppButton>
    </div>
  );
}
