import { memo } from "react";
import { useTranslation } from "react-i18next";
import {
  CalendarClockIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  LoaderCircleIcon,
} from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { AppSwitch } from "@/components/app/app-switch";
import { ActivationGatePrompt } from "@/components/activation-gate";
import { VirtualScroller } from "@/components/virtual-scroller";
import { errorKey } from "@/lib/journey-copy";
import { platformKey } from "@/lib/library";
import type { ScheduleRow, ScheduleRun } from "@/lib/schedules";
import { nextRunPresentation, periodHours, type SchedulesState } from "@/lib/schedules-state";
import { cn } from "@/lib/utils";

/**
 * The schedules page's list surface (T 3.8, J5 step 3–4): one card row
 * per scheduled task — the name, the target badges, the readable mode,
 * the next-run presentation, and the enable/disable switch (TSK-04) — with the
 * per-task run history expandable inside (J5 step 4: run history,
 * per-run statistics) through the windowed virtual scroller (IA-03; the run history
 * is the unbounded side — a 1h-interval task accumulates runs daily —
 * while the task list itself is bounded by the user's own schedule
 * count and renders directly).
 *
 * Rows are memoized components (IA-03's partial-update half): the
 * event bridge's re-read replaces the rows array, but a row whose
 * object identity survived (the reducer's `loaded` replaces all — the
 * schedules list is small by domain, the full re-read is the design)
 * skips re-render. The run rows reuse the task center's own counters
 * vocabulary (discovered/completed/skipped), one spelling everywhere.
 */

/** The run-history row-height estimate until a row is measured. */
const RUN_ROW_ESTIMATE_PX = 44;

/** The run-history overscan rows beyond the viewport. */
const RUN_OVERSCAN = 6;

export function SchedulesList({
  state,
  now,
  paused,
  onExpand,
  onToggle,
  onEdit,
}: {
  state: SchedulesState;
  /** The wall clock the next-run presentations resolve against (epoch ms). */
  now: number;
  /**
   * The scheduler is not running (T 4.6 / FR-SH-09 ACT-04: no scheduler
   * exists while activation is not in force) — the next-run line reads
   * "paused" instead of a time the paused scheduler will not honor.
   */
  paused: boolean;
  onExpand: (taskId: number) => void;
  onToggle: (taskId: number, enabled: boolean) => void;
  onEdit: (taskId: number) => void;
}) {
  const { t } = useTranslation();
  return (
    <div
      className="flex flex-col gap-2"
      aria-label={t("pages.schedules.title")}
      data-schedules-list="true"
    >
      {state.rows.map((row) => (
        <ScheduleRowView
          key={row.task_id}
          row={row}
          now={now}
          paused={paused}
          expanded={state.expanded === row.task_id}
          runs={state.runs[row.task_id]}
          runsLoading={state.runs_loading && state.expanded === row.task_id}
          runsError={state.runs_error}
          toggling={state.toggling.includes(row.task_id)}
          actionError={state.action_error?.task_id === row.task_id ? state.action_error : null}
          onExpand={onExpand}
          onToggle={onToggle}
          onEdit={onEdit}
        />
      ))}
    </div>
  );
}

// ---------------------------------------------------------------------------
// The schedule row (memoized — the partial-update contract)
// ---------------------------------------------------------------------------

/** One scheduled task's row: the identity line, the mode/next-run line, the actions. */
const ScheduleRowView = memo(function ScheduleRowView({
  row,
  now,
  paused,
  expanded,
  runs,
  runsLoading,
  runsError,
  toggling,
  actionError,
  onExpand,
  onToggle,
  onEdit,
}: {
  row: ScheduleRow;
  now: number;
  paused: boolean;
  expanded: boolean;
  runs: ScheduleRun[] | undefined;
  runsLoading: boolean;
  runsError: string | null;
  toggling: boolean;
  actionError: { task_id: number; code: string } | null;
  onExpand: (taskId: number) => void;
  onToggle: (taskId: number, enabled: boolean) => void;
  onEdit: (taskId: number) => void;
}) {
  const { t } = useTranslation();
  const disabled = row.state === "disabled";
  const next = nextRunPresentation(row, now);

  return (
    <div
      data-schedule={row.task_id}
      className={cn(
        "bg-card text-card-foreground shadow-elevation-1 flex flex-col gap-1.5 rounded-lg border p-3",
        disabled && "opacity-70",
      )}
    >
      {/* — the identity line: title · mode/platform badges · running · the
          enable/disable switch (TSK-04: disabling stops the triggers; an in-flight
          run finishes as-is, A2) — */}
      <div className="flex min-w-0 items-center gap-2">
        <p className="min-w-0 flex-1 truncate text-sm font-medium">{row.title}</p>
        {(() => {
          const modeKey = modeKeyOf(row.mode);
          return modeKey ? <AppBadge tone="muted">{t(modeKey)}</AppBadge> : null;
        })()}
        {(() => {
          if (!row.platform) return null;
          const key = platformKey(row.platform);
          return key ? (
            <AppBadge tone="muted">{t(key)}</AppBadge>
          ) : (
            <AppBadge tone="muted">{row.platform}</AppBadge>
          );
        })()}
        {row.has_active_run ? (
          <AppBadge tone="default" data-schedule-running={row.task_id}>
            {t("schedules.badge.running")}
          </AppBadge>
        ) : null}
        <label className="text-muted-foreground ml-auto flex shrink-0 items-center gap-1.5 text-xs">
          <span className="sr-only">{t("schedules.toggle.aria")}</span>
          <AppSwitch
            data-schedule-toggle={row.task_id}
            checked={!disabled}
            disabled={toggling}
            onCheckedChange={(enabled) => onToggle(row.task_id, enabled)}
          />
        </label>
      </div>

      {/* — the mode + next-run line (J5 step 3's mode/next-run columns) — */}
      <div className="text-muted-foreground flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs">
        <span data-schedule-mode={row.task_id}>
          {row.trigger.kind === "interval"
            ? t("schedules.mode.interval", { hours: periodHours(row.trigger.secs) })
            : t("schedules.mode.idle", { hours: periodHours(row.trigger.secs) })}
        </span>
        <span>·</span>
        {/* T 4.6 (FR-SH-09 ACT-04): while no scheduler runs, the row
            keeps its name, mode, and history (untouched); the next-run
            line reads "paused", never a time the stopped scheduler will
            not honor. */}
        {paused ? (
          <span data-schedule-next="paused">{t("schedules.next_run_paused")}</span>
        ) : (
          <NextRunViewLine view={next} />
        )}
      </div>

      {/* — the actions: edit (FR-SC-07), the run-history expand — */}
      <div className="flex items-center gap-2">
        <AppButton
          data-schedule-edit={row.task_id}
          variant="outline"
          size="sm"
          onClick={() => onEdit(row.task_id)}
        >
          {t("schedules.edit")}
        </AppButton>
        <AppButton
          data-schedule-expand={row.task_id}
          variant="ghost"
          size="sm"
          aria-expanded={expanded}
          onClick={() => onExpand(row.task_id)}
        >
          {expanded ? (
            <ChevronDownIcon className="size-4" aria-hidden="true" />
          ) : (
            <ChevronRightIcon className="size-4" aria-hidden="true" />
          )}
          {expanded ? t("schedules.collapse_runs") : t("schedules.expand_runs")}
        </AppButton>
        {actionError ? (
          // T 4.6 (FR-SH-09): enabling while the gate is closed renders
          // the gate's own prompt (with the go-activate action where
          // that path is open); any other action error renders as before.
          <span className="text-destructive text-xs" role="status">
            <ActivationGatePrompt code={actionError.code} />
          </span>
        ) : null}
      </div>

      {/* — the expanded run history (J5 step 4: per-run statistics) — */}
      {expanded ? (
        <RunHistory taskId={row.task_id} runs={runs} loading={runsLoading} error={runsError} />
      ) : null}
    </div>
  );
});

/** The next-run line's presentation variants (the NULL/past semantics). */
function NextRunViewLine({ view }: { view: ReturnType<typeof nextRunPresentation> }) {
  const { t, i18n } = useTranslation();
  switch (view.kind) {
    case "time":
      return (
        <span data-schedule-next="time">
          {t("schedules.next_run")}{" "}
          {new Intl.DateTimeFormat(i18n.language, {
            month: "numeric",
            day: "numeric",
            hour: "2-digit",
            minute: "2-digit",
          }).format(view.at)}
        </span>
      );
    case "merged":
      // TSK-03: the trigger that arrived while the previous run still
      // executes — merged, not queued, no alarm.
      return (
        <span data-schedule-next="merged" className="text-amber-600 dark:text-amber-400">
          {t("schedules.next.merged")}
        </span>
      );
    case "pending-first":
    case "due":
      return <span data-schedule-next="due">{t("schedules.next.due")}</span>;
    case "waiting-idle":
      return <span data-schedule-next="idle">{t("schedules.next.waiting_idle")}</span>;
    case "disabled":
      return <span data-schedule-next="disabled">{t("schedules.next.disabled")}</span>;
  }
}

/** The target kind codes → the J2 tab labels (the mode badge). */
const MODE_KEYS = {
  author_posts: "library.browse.mode_post",
  author_likes: "library.browse.mode_like",
  author_collections: "library.browse.mode_collect",
  single_work: "tasks.mode_single_work",
} as const;

/** The mode badge's locale key for a task's target kind. */
function modeKeyOf(mode: string | null): (typeof MODE_KEYS)[keyof typeof MODE_KEYS] | null {
  if (!mode) return null;
  return MODE_KEYS[mode as keyof typeof MODE_KEYS] ?? null;
}

// ---------------------------------------------------------------------------
// The run history (J5 step 4)
// ---------------------------------------------------------------------------

/**
 * The expanded row's run history: the windowed scroller inside a
 * bounded-height container (IA-03 — the history is the unbounded side
 * of the page; the payload cap is the command's, the DOM bound is the
 * scroller's). The rows reuse the task center's counters vocabulary.
 */
function RunHistory({
  taskId,
  runs,
  loading,
  error,
}: {
  taskId: number;
  runs: ScheduleRun[] | undefined;
  loading: boolean;
  error: string | null;
}) {
  const { t } = useTranslation();
  if (loading && !runs) {
    return (
      <div className="text-muted-foreground flex items-center gap-1.5 py-1 text-xs" role="status">
        <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
        {t("schedules.runs.loading")}
      </div>
    );
  }
  if (error !== null && !runs) {
    return <p className="text-destructive py-1 text-xs">{t("schedules.runs.error")}</p>;
  }
  if (!runs || runs.length === 0) {
    return <p className="text-muted-foreground py-1 text-xs">{t("schedules.runs.empty")}</p>;
  }

  const renderRow = (index: number) => {
    const run = runs[index];
    if (!run) return null;
    return <RunRowView key={run.run_id} run={run} />;
  };

  return (
    <div className="border-t pt-1.5" data-schedule-runs={taskId}>
      <p className="text-muted-foreground mb-1 text-xs font-medium">
        {t("schedules.runs.title", { count: runs.length })}
      </p>
      {/* The bounded viewport: the scroller's own flex fill inside a
          fixed-height wrapper (IA-03's windowed list, the history side). */}
      <div className="flex h-52 flex-col">
        <VirtualScroller
          resetKey={`runs-${taskId}`}
          rowCount={runs.length}
          estimatedRowHeight={RUN_ROW_ESTIMATE_PX}
          overscan={RUN_OVERSCAN}
          renderRow={renderRow}
          onViewportWidth={() => {
            /* the run rows are single-column: no width reaction */
          }}
          scrollAttribute="data-schedule-runs-scroll"
          footer={<div style={{ height: 4 }} aria-hidden="true" />}
        />
      </div>
    </div>
  );
}

/** One run-history row: the state, the counters (J5 step 4's per-run statistics), the window. */
const RunRowView = memo(function RunRowView({ run }: { run: ScheduleRun }) {
  const { t, i18n } = useTranslation();
  const finished = run.finished_at ? Date.parse(run.finished_at) : null;
  return (
    <div
      data-schedule-run={run.run_id}
      className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 border-b border-dashed px-1 py-1.5 text-xs last:border-b-0"
    >
      <span className="shrink-0 font-medium">{runStateLabel(run.state, t)}</span>{" "}
      <span className="text-muted-foreground" data-schedule-run-stats={run.run_id}>
        {t("tasks.stats", {
          discovered: run.stats.discovered,
          completed: run.stats.completed,
          skipped: run.stats.skipped,
        })}
        {run.stats.failed > 0 ? ` · ${t("tasks.stats_failed", { failed: run.stats.failed })}` : ""}
        {run.stats.rejected > 0
          ? ` · ${t("tasks.stats_rejected", { rejected: run.stats.rejected })}`
          : ""}
        {run.stats.retries > 0
          ? ` · ${t("tasks.stats_retries", { retries: run.stats.retries })}`
          : ""}
      </span>
      {finished !== null && !Number.isNaN(finished) ? (
        <span className="text-muted-foreground/80 flex shrink-0 items-center gap-1">
          <CalendarClockIcon className="size-3" aria-hidden="true" />
          {new Intl.DateTimeFormat(i18n.language, {
            month: "numeric",
            day: "numeric",
            hour: "2-digit",
            minute: "2-digit",
          }).format(finished)}
        </span>
      ) : null}
      {run.failure_code ? (
        <span className="text-destructive shrink-0" data-schedule-run-failure>
          {t(errorKey(run.failure_code))}
        </span>
      ) : null}
    </div>
  );
});

/** The run states → the task center's own state labels (one vocabulary). */
const RUN_STATE_KEYS = {
  queued: "tasks.state.queued",
  running: "tasks.state.running",
  finishing: "tasks.state.finishing",
  succeeded: "tasks.state.succeeded",
  partial: "tasks.state.partial",
  failed: "tasks.state.failed",
  cancelled: "tasks.state.cancelled",
} as const;

/** A run state's label (the task center's own spelling — one vocabulary). */
function runStateLabel(state: string, t: ReturnType<typeof useTranslation>["t"]): string {
  const key = RUN_STATE_KEYS[state as keyof typeof RUN_STATE_KEYS];
  // Cast narrows the i18next TFunction deep instantiation (TS2589) once the key union grows; no runtime change (DR-3).
  return key ? (t as (k: string) => string)(key) : state;
}
