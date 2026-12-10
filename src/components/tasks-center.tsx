import { memo, useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDownIcon, ChevronRightIcon, LoaderCircleIcon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { VirtualScroller } from "@/components/virtual-scroller";
import { errorKey } from "@/lib/journey-copy";
import { platformKey } from "@/lib/library";
import type { TaskItem, TaskRunRow } from "@/lib/tasks";
import {
  actionCopy,
  backingOffRemaining,
  canCancel,
  canRetryItem,
  formatDurationParts,
  isCancelDisabledHint,
  isRetryDisabledHint,
  runDurationSeconds,
  zeroProgressNote,
  type TasksState,
  type ZeroProgressNoteKey,
} from "@/lib/tasks-state";

/**
 * The task center's surface (T 2.7, J2 step 5): the active section
 * (bounded — at most one active run per task, TSK-02, under the
 * concurrency gate) rendered directly, the history section through the
 * windowed virtual scroller (IA-03: 1000+ rows, the visible window is
 * the mount set), and the expanded item detail inside the row (the
 * retry surface).
 *
 * Rows are memoized components (IA-03's partial-update half: a
 * `row-updated` event replaces exactly one row object; the memo skips
 * every other row). The FB-01 event bridge lives in the page
 * (`pages/tasks-page.tsx`); this component is rendering only.
 */

/** The history row-height estimate until a row is measured. */
const ROW_ESTIMATE_PX = 72;

/** The overscan rows beyond the viewport. */
const OVERSCAN = 8;

export function TasksCenter({
  state,
  onExpand,
  onCancel,
  onRetry,
  boundAccount,
  rebindChoices,
  onRebind,
}: {
  state: TasksState;
  onExpand: (runId: number) => void;
  onCancel: (runId: number) => void;
  onRetry: (item: TaskItem) => void;
  /** The account-label lookup for the bound rows' chips (T 3.4):
   * account_id → label; the page owns the fetch. */
  boundAccount: (accountId: string) => string | null;
  /** The rebind select's choices: the active accounts (T 3.4, H1). */
  rebindChoices: Array<{ account_id: string; label: string }>;
  /** The rebind lane (one task's row write). */
  onRebind: (taskId: number, accountId: string, runId: number) => void;
}) {
  const { t } = useTranslation();
  // The countdown clock: the page's 1s tick event re-renders this
  // component (the reducer's tick revision moves), and each render
  // reads the wall clock once — the countdown is local, no events
  // (T 2.3's design).
  const now = useMemo(() => Date.now(), [state.tick]);

  const activeRows = state.rows.filter(
    (row) => row.state === "queued" || row.state === "running" || row.state === "finishing",
  );
  const historyRows = state.rows.filter(
    (row) => row.state !== "queued" && row.state !== "running" && row.state !== "finishing",
  );

  const renderRow = useCallback(
    (index: number) => {
      const row = historyRows[index];
      if (!row) return null;
      const zeroProgress = zeroProgressNote(row, now);
      return (
        <RunRow
          key={row.run_id}
          row={row}
          duration={runDurationSeconds(row, now)}
          remaining={backingOffRemaining(state, row.run_id, now)}
          expanded={state.expanded === row.run_id}
          items={state.items[row.run_id]}
          itemsLoading={state.items_loading && state.expanded === row.run_id}
          canceling={state.canceling.includes(row.run_id)}
          retrying={state.retrying}
          actionError={state.action_error?.run_id === row.run_id ? state.action_error : null}
          zeroKey={zeroProgress?.key ?? null}
          zeroMinutes={zeroProgress?.minutes ?? 0}
          onExpand={onExpand}
          onCancel={onCancel}
          onRetry={onRetry}
          boundAccount={boundAccount}
          rebindChoices={rebindChoices}
          onRebind={onRebind}
        />
      );
    },
    [historyRows, now, state, onExpand, onCancel, onRetry, boundAccount, rebindChoices, onRebind],
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3" aria-label={t("pages.tasks.title")}>
      {/* — active: the bounded active section — */}
      {activeRows.length > 0 ? (
        <section
          className="flex flex-col gap-2"
          aria-label={t("tasks.section_active")}
          data-tasks-active="true"
        >
          <h2 className="text-muted-foreground text-xs font-medium tracking-wide uppercase">
            {t("tasks.section_active")}
          </h2>
          {activeRows.map((row) => {
            const zeroProgress = zeroProgressNote(row, now);
            return (
              <RunRow
                key={row.run_id}
                row={row}
                duration={runDurationSeconds(row, now)}
                remaining={backingOffRemaining(state, row.run_id, now)}
                expanded={state.expanded === row.run_id}
                items={state.items[row.run_id]}
                itemsLoading={state.items_loading && state.expanded === row.run_id}
                canceling={state.canceling.includes(row.run_id)}
                retrying={state.retrying}
                actionError={state.action_error?.run_id === row.run_id ? state.action_error : null}
                zeroKey={zeroProgress?.key ?? null}
                zeroMinutes={zeroProgress?.minutes ?? 0}
                onExpand={onExpand}
                onCancel={onCancel}
                onRetry={onRetry}
                boundAccount={boundAccount}
                rebindChoices={rebindChoices}
                onRebind={onRebind}
              />
            );
          })}
        </section>
      ) : null}

      {/* — history: the windowed section — */}
      {historyRows.length > 0 ? (
        <section
          className="flex min-h-0 flex-1 flex-col gap-2"
          aria-label={t("tasks.section_history")}
          data-tasks-history="true"
        >
          <h2 className="text-muted-foreground text-xs font-medium tracking-wide uppercase">
            {t("tasks.section_history")}
          </h2>
          <VirtualScroller
            resetKey="history"
            rowCount={historyRows.length}
            estimatedRowHeight={ROW_ESTIMATE_PX}
            overscan={OVERSCAN}
            renderRow={renderRow}
            onViewportWidth={() => {
              /* the task rows are single-column: no width reaction */
            }}
            scrollAttribute="data-tasks-scroll"
            footer={<div style={{ height: 8 }} aria-hidden="true" />}
          />
        </section>
      ) : null}
    </div>
  );
}

// ---------------------------------------------------------------------------
// The run row (memoized — the partial-update contract)
// ---------------------------------------------------------------------------

/** One run row: the title line, the counters, the current action, the duration, the actions. */
const RunRow = memo(function RunRow({
  row,
  duration,
  remaining,
  expanded,
  items,
  itemsLoading,
  canceling,
  retrying,
  actionError,
  zeroKey,
  zeroMinutes,
  onExpand,
  onCancel,
  onRetry,
  boundAccount,
  rebindChoices,
  onRebind,
}: {
  row: TaskRunRow;
  /**
   * The row's duration in seconds (the parent computes it from the
   * wall clock — the running rows' duration advances with the 1s tick;
   * terminal rows read their frozen window), `null` while queued.
   */
  duration: number | null;
  /** The J2-E countdown's current value (null when not backing off). */
  remaining: number | null;
  /** Whether this row is the expanded one. */
  expanded: boolean;
  /** The expanded row's cached items. */
  items: TaskItem[] | undefined;
  /** The item detail's in-flight state. */
  itemsLoading: boolean;
  /** Whether this row's cancel is in flight. */
  canceling: boolean;
  /** The in-flight retry item ids (the detail's busy faces). */
  retrying: number[];
  /** This row's inline action rejection, when any. */
  actionError: { run_id: number; code: string } | null;
  /** UX-R1-10: the 0-progress note's key, when this row renders one. */
  zeroKey: ZeroProgressNoteKey | null;
  /** UX-R1-10: the 0-progress note's elapsed-minutes figure. */
  zeroMinutes: number;
  onExpand: (runId: number) => void;
  onCancel: (runId: number) => void;
  onRetry: (item: TaskItem) => void;
  /** The account-label lookup (T 3.4): the bound chip's text. */
  boundAccount: (accountId: string) => string | null;
  /** The rebind select's choices (the active accounts). */
  rebindChoices: Array<{ account_id: string; label: string }>;
  /** The rebind lane (one task's row write). */
  onRebind: (taskId: number, accountId: string, runId: number) => void;
}) {
  const { t } = useTranslation();
  const action = actionCopy(row, remaining);
  const active = row.state === "queued" || row.state === "running" || row.state === "finishing";
  // T 3.4 (FR-AC-07 view/rebind): the bound-account chip — the label
  // from the page's account lookup, the id as the data face; the
  // rebind select offers the active accounts (H1: one task's row).
  const boundLabel = row.account_id ? boundAccount(row.account_id) : null;

  return (
    <div
      data-task-run={row.run_id}
      className="bg-card text-card-foreground shadow-elevation-1 flex flex-col gap-1.5 rounded-lg border p-3"
    >
      {/* — the title line: title · mode/platform badges · state — */}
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
        {row.account_id ? (
          <span
            className="text-muted-foreground flex items-center gap-1 text-xs"
            data-task-bound-account={row.account_id}
          >
            <span>·</span>
            <span>{t("tasks.bound_account", { label: boundLabel ?? row.account_id })}</span>
            {rebindChoices.length > 0 ? (
              <select
                className="bg-secondary text-secondary-foreground rounded border px-1 py-0.5 text-xs"
                value={row.account_id}
                aria-label={t("tasks.rebind_aria")}
                data-task-rebind={row.task_id}
                onChange={(event) => {
                  if (event.target.value !== row.account_id) {
                    onRebind(row.task_id, event.target.value, row.run_id);
                  }
                }}
              >
                {/* The current binding stays selectable (the no-op guard
                    above keeps an unchanged pick inert). */}
                <option value={row.account_id}>{boundLabel ?? row.account_id}</option>
                {rebindChoices
                  .filter((choice) => choice.account_id !== row.account_id)
                  .map((choice) => (
                    <option key={choice.account_id} value={choice.account_id}>
                      {choice.label}
                    </option>
                  ))}
              </select>
            ) : null}
          </span>
        ) : null}
        <StateBadge state={row.state} />
      </div>

      {/* — the counters line (J2 step 5): discovered X · completed Y · skipped Z — */}
      <div className="text-muted-foreground flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs">
        <span data-task-counts>
          {t("tasks.stats", {
            discovered: row.stats.discovered,
            completed: row.stats.completed,
            skipped: row.stats.skipped,
          })}
          {row.stats.failed > 0
            ? ` · ${t("tasks.stats_failed", { failed: row.stats.failed })}`
            : ""}
          {row.stats.rejected > 0
            ? ` · ${t("tasks.stats_rejected", { rejected: row.stats.rejected })}`
            : ""}
        </span>
        {row.stats.retries > 0 ? (
          <span className="text-muted-foreground/80">
            · {t("tasks.stats_retries", { retries: row.stats.retries })}
          </span>
        ) : null}
        {duration !== null ? (
          <span>
            ·{" "}
            {t("tasks.duration", {
              minutes: formatDurationParts(duration).minutes,
              seconds: formatDurationParts(duration).seconds,
            })}
          </span>
        ) : null}
      </div>

      {/* — the current action / the failure reason — */}
      <div className="flex min-w-0 flex-wrap items-center gap-x-2 text-xs">
        {action ? (
          <span
            className={
              action.key === "tasks.action.backing_off"
                ? "text-amber-600 dark:text-amber-400"
                : "text-muted-foreground"
            }
            data-task-action={action.key}
          >
            {action.key === "tasks.action.downloading"
              ? t("tasks.action.downloading", {
                  index: (action.params?.index as number) ?? 0,
                  count: (action.params?.count as number) ?? 0,
                })
              : action.key === "tasks.action.backing_off"
                ? t("tasks.action.backing_off", {
                    time: (action.params?.time as string) ?? "",
                  })
                : t(action.key)}
          </span>
        ) : zeroKey !== null ? (
          // UX-R1-10 (T U.13): the 0-progress fallback note — a row
          // with no live action and no discoveries renders the
          // lightweight explanation (the queued-branch copy is driven
          // by the run state machine's own gate signal; the
          // long-running branch is the neutral time-based hint — the
          // note judges only the row's own data, never its identity).
          <span className="text-muted-foreground" data-task-zero-progress={zeroKey}>
            {t(zeroKey, { minutes: zeroMinutes })}
          </span>
        ) : null}
        {row.failure_code ? (
          // The row's failure reason (errors.<code>): the login-expiry
          // marker rides the same surface (ACC-02's task-center half —
          // the expired-session copy renders with its own key, never a
          // modal); the attribute carries the code for the
          // parity/evidence checks.
          <span className="text-destructive" data-task-failure={row.failure_code}>
            {t(errorKey(row.failure_code))}
          </span>
        ) : null}
      </div>

      {/* — the row's actions: cancel (active), expand (detail) — */}
      <div className="flex items-center gap-2">
        {active ? (
          <AppButton
            data-task-cancel={row.run_id}
            variant="outline"
            size="sm"
            disabled={!canCancel(row) || canceling}
            title={isCancelDisabledHint(row) ? t("tasks.cancel_queued_hint") : undefined}
            onClick={() => onCancel(row.run_id)}
          >
            {canceling ? (
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
            ) : null}
            {t("tasks.cancel")}
          </AppButton>
        ) : null}
        <AppButton
          data-task-expand={row.run_id}
          variant="ghost"
          size="sm"
          aria-expanded={expanded}
          onClick={() => onExpand(row.run_id)}
        >
          {expanded ? (
            <ChevronDownIcon className="size-4" aria-hidden="true" />
          ) : (
            <ChevronRightIcon className="size-4" aria-hidden="true" />
          )}
          {expanded ? t("tasks.collapse") : t("tasks.expand")}
        </AppButton>
        {actionError ? (
          <span className="text-destructive text-xs" role="status">
            {t(errorKey(actionError.code))}
          </span>
        ) : null}
      </div>

      {/* — the expanded item detail (the retry surface) — */}
      {expanded ? (
        <ItemDetail
          runId={row.run_id}
          items={items}
          loading={itemsLoading}
          onRetry={onRetry}
          retrying={retrying}
        />
      ) : null}
    </div>
  );
});

// ---------------------------------------------------------------------------
// The item detail
// ---------------------------------------------------------------------------

/** The expanded row's item list: states, reasons, retry buttons. */
function ItemDetail({
  runId,
  items,
  loading,
  onRetry,
  retrying,
}: {
  runId: number;
  items: TaskItem[] | undefined;
  loading: boolean;
  onRetry: (item: TaskItem) => void;
  retrying: number[];
}) {
  const { t } = useTranslation();
  if (loading && !items) {
    return (
      <div className="text-muted-foreground flex items-center gap-1.5 py-1 text-xs" role="status">
        <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
        {t("tasks.items.loading")}
      </div>
    );
  }
  if (!items || items.length === 0) {
    return <p className="text-muted-foreground py-1 text-xs">{t("tasks.items.empty")}</p>;
  }
  return (
    <div className="border-t pt-1.5" data-task-items={runId}>
      <p className="text-muted-foreground mb-1 text-xs font-medium">
        {t("tasks.items.title", { count: items.length })}
      </p>
      <div className="flex flex-col gap-1">
        {items.map((item) => (
          <ItemRow
            key={item.item_id}
            item={item}
            onRetry={onRetry}
            busy={retrying.includes(item.item_id)}
          />
        ))}
      </div>
    </div>
  );
}

/** One item row: the work id, the state, the reason, the retry. */
const ItemRow = memo(function ItemRow({
  item,
  onRetry,
  busy,
}: {
  item: TaskItem;
  onRetry: (item: TaskItem) => void;
  /** Whether this item's retry is in flight. */
  busy: boolean;
}) {
  const { t } = useTranslation();
  const retryable = canRetryItem(item);
  return (
    <div
      data-task-item={item.item_id}
      className="flex min-w-0 items-center gap-2 rounded border border-dashed px-2 py-1 text-xs"
    >
      <span className="text-muted-foreground w-28 shrink-0 truncate" title={item.work_id}>
        {t("tasks.item.work", { id: item.work_id.slice(0, 12) })}
      </span>
      <ItemStateBadge state={item.state} />
      {item.failure_code ? (
        <span className="text-destructive min-w-0 flex-1 truncate">
          {t(errorKey(item.failure_code))}
        </span>
      ) : (
        <span className="flex-1" />
      )}
      {item.attempt_count > 0 ? (
        <span className="text-muted-foreground/80 shrink-0">
          {t("tasks.item.attempts", { count: item.attempt_count })}
        </span>
      ) : null}
      {item.state === "failed" ? (
        <AppButton
          data-task-retry={item.item_id}
          variant="outline"
          size="sm"
          className="h-6 px-2 text-xs"
          disabled={!retryable || busy}
          title={isRetryDisabledHint(item) ? t("tasks.retry_exhausted_hint") : undefined}
          onClick={() => onRetry(item)}
        >
          {busy ? <LoaderCircleIcon className="size-3 animate-spin" aria-hidden="true" /> : null}
          {t("tasks.retry")}
        </AppButton>
      ) : null}
    </div>
  );
});

// ---------------------------------------------------------------------------
// Badges
// ---------------------------------------------------------------------------

/** The run state codes → badge locale keys (task-model §3.2's vocabulary). */
const RUN_STATE_KEYS = {
  queued: "tasks.state.queued",
  running: "tasks.state.running",
  finishing: "tasks.state.finishing",
  succeeded: "tasks.state.succeeded",
  partial: "tasks.state.partial",
  failed: "tasks.state.failed",
  cancelled: "tasks.state.cancelled",
} as const;

/** The run state's badge (task-model §3.2's vocabulary). */
function StateBadge({ state }: { state: string }) {
  const { t } = useTranslation();
  const tone =
    state === "succeeded"
      ? "default"
      : state === "partial"
        ? "muted"
        : state === "failed" || state === "cancelled"
          ? "danger"
          : "muted";
  const key = RUN_STATE_KEYS[state as keyof typeof RUN_STATE_KEYS];
  return (
    <AppBadge tone={tone} data-task-state={state}>
      {key ? t(key) : state}
    </AppBadge>
  );
}

/** The item state codes → badge locale keys (task-model §3.3's vocabulary). */
const ITEM_STATE_KEYS = {
  pending: "tasks.item_state.pending",
  fetching_meta: "tasks.item_state.fetching_meta",
  downloading: "tasks.item_state.downloading",
  succeeded: "tasks.item_state.succeeded",
  skipped: "tasks.item_state.skipped",
  rejected: "tasks.item_state.rejected",
  failed: "tasks.item_state.failed",
} as const;

/** The item state's badge (task-model §3.3's vocabulary). */
function ItemStateBadge({ state }: { state: string }) {
  const { t } = useTranslation();
  const tone = state === "failed" || state === "rejected" ? "danger" : "muted";
  const key = ITEM_STATE_KEYS[state as keyof typeof ITEM_STATE_KEYS];
  return (
    <AppBadge tone={tone} className="shrink-0">
      {key ? t(key) : state}
    </AppBadge>
  );
}

/** The target kind codes → the J2 tab labels (the mode badge). */
const MODE_KEYS = {
  author_posts: "library.browse.mode_post",
  author_likes: "library.browse.mode_like",
  author_collections: "library.browse.mode_collect",
  single_work: "tasks.mode_single_work",
  // T 3.4 (J3): the account kinds reuse the behavior badges — a
  // my_likes run rows under the same likes-caliber badge.
  my_likes: "library.browse.mode_like",
  my_collections: "library.browse.mode_collect",
} as const;

/** The mode badge's locale key for a task's target kind. */
function modeKeyOf(mode: string | null): (typeof MODE_KEYS)[keyof typeof MODE_KEYS] | null {
  if (!mode) return null;
  return MODE_KEYS[mode as keyof typeof MODE_KEYS] ?? null;
}
