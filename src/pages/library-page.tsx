import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type Dispatch,
} from "react";
import { useTranslation } from "react-i18next";
import { LoaderCircleIcon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { AppInput } from "@/components/app/app-input";
import { AppProgress } from "@/components/app/app-progress";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { AppSwitch } from "@/components/app/app-switch";
import { AppToast } from "@/components/app/app-toast";
import {
  formatBytes,
  initialJourneyState,
  isTerminalStatus,
  journeyReducer,
  progressFraction,
  runDisplayName,
  type JourneyEvent,
  type JourneyState,
  type RunView,
} from "@/lib/journey-state";
import {
  freshInstallOptions,
  listWorkRuns,
  onRunProgress,
  previewNaming,
  previewWork,
  revealPath,
  startSingleWork,
  type NamingSample,
  type PreviewCard,
} from "@/lib/acquisition";

// The library page (T 1.9 / J1): the home page — the resident smart bar,
// the inline preview card, the config drawer, the in-progress entries,
// the completion toast, and the "recent additions" grid (M1: the runs
// this session landed; the full library browse is Phase 2). The journey's
// state transitions live in the pure reducer (`src/lib/journey-state.ts`)
// — this page is the event wiring: IPC in, events out.

/** The quality select's fixed choices (the engine accepts any label). */
const QUALITY_VALUES = ["highest", "1080p", "720p", "540p"] as const;

/** The naming preview's debounce (a local pure computation, still IPC). */
const NAMING_PREVIEW_DEBOUNCE_MS = 250;

/** The stable error codes → locale keys (the Rust `ALL_CODES` mirror);
 * the typed `t()` takes literal keys, so the closed code set maps
 * explicitly — an unknown code falls back to the network copy. */
const ERROR_KEYS = {
  network: "errors.network",
  rate_limited: "errors.rate_limited",
  login_expired: "errors.login_expired",
  paid_content: "errors.paid_content",
  drm_content: "errors.drm_content",
  target_not_public: "errors.target_not_public",
  target_not_found: "errors.target_not_found",
  unsupported_link: "errors.unsupported_link",
  short_link_unresolved: "errors.short_link_unresolved",
  deferred_target: "errors.deferred_target",
  sign_failure: "errors.sign_failure",
  disk_full: "errors.disk_full",
  disk_error: "errors.disk_error",
  invalid_naming_template: "errors.invalid_naming_template",
  no_content_selected: "errors.no_content_selected",
  no_content_available: "errors.no_content_available",
} as const;

/** The locale key of a stable error code. */
function errorKey(code: string): (typeof ERROR_KEYS)[keyof typeof ERROR_KEYS] {
  return ERROR_KEYS[code as keyof typeof ERROR_KEYS] ?? "errors.network";
}

/** The work types → type-badge locale keys. */
const TYPE_KEYS = {
  video: "library.type.video",
  image_gallery: "library.type.image_gallery",
  image: "library.type.image",
} as const;

/** The locale key of a work-type badge. */
function typeKey(workType: string): (typeof TYPE_KEYS)[keyof typeof TYPE_KEYS] {
  return TYPE_KEYS[workType as keyof typeof TYPE_KEYS] ?? "library.type.video";
}

/** The non-terminal run phases → locale keys (downloading interpolates). */
const PHASE_KEYS = {
  pending: "library.run.phase_pending",
  parsing: "library.run.phase_parsing",
  fetching: "library.run.phase_fetching",
  registering: "library.run.phase_registering",
} as const;

/** The registration outcomes → locale keys (the engine's stable codes). */
const REGISTER_KEYS = {
  created: "library.details.register.created",
  skipped: "library.details.register.skipped",
  conflict: "library.details.register.conflict",
} as const;

/** The locale key of a registration outcome. */
function registerKey(code: string): (typeof REGISTER_KEYS)[keyof typeof REGISTER_KEYS] {
  return REGISTER_KEYS[code as keyof typeof REGISTER_KEYS] ?? "library.details.register.created";
}

/** The drawer's content-switch rows: i18n labels over the switch keys. */
const SWITCH_ROWS = [
  { key: "video", labelKey: "library.drawer.switches.video" },
  { key: "cover", labelKey: "library.drawer.switches.cover" },
  { key: "music", labelKey: "library.drawer.switches.music" },
  { key: "avatar", labelKey: "library.drawer.switches.avatar" },
  { key: "metadata_json", labelKey: "library.drawer.switches.metadata_json" },
] as const;

export function LibraryPage() {
  const { t } = useTranslation();
  const [state, dispatch] = useReducer(journeyReducer, freshInstallOptions(), initialJourneyState);
  const [detailsRunId, setDetailsRunId] = useState<number | null>(null);
  // The in-flight preview's url — a stale-answer guard beside the
  // reducer's own (the reducer only accepts the bar's in-flight url).
  const previewInFlight = useRef<string | null>(null);

  // — the journey's IPC entry points —
  const startPreview = useCallback((rawUrl: string) => {
    const url = rawUrl.trim();
    if (!url) return;
    previewInFlight.current = url;
    dispatch({ type: "preview-started", url });
    previewWork(url)
      .then((card) => {
        if (previewInFlight.current !== url) return;
        dispatch({ type: "preview-resolved", url, card });
      })
      .catch((error: { code?: string }) => {
        if (previewInFlight.current !== url) return;
        dispatch({ type: "preview-failed", url, code: error.code ?? "network" });
      });
  }, []);

  const startCollect = useCallback(
    (url: string, card: PreviewCard | null) => {
      startSingleWork(url, state.options)
        .then((runId) => {
          dispatch({ type: "collect-started", runId, card });
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "collect-start-failed", code: error.code ?? "network" });
        });
    },
    [state.options],
  );

  // — the global paste entry (IA-02): Ctrl+V anywhere starts the
  // journey — no focus needed. A paste event carries its own clipboard
  // text (no clipboard polling — that is Phase 4's "do not").
  useEffect(() => {
    const onPaste = (event: ClipboardEvent) => {
      const target = event.target as HTMLElement | null;
      const intoEditable =
        target?.isContentEditable === true ||
        target?.tagName === "INPUT" ||
        target?.tagName === "TEXTAREA";
      // A paste aimed at another editable field (the drawer's template
      // input) edits that field; everything else starts the journey.
      if (intoEditable && target?.dataset.journeyInput !== "true") return;
      const text = event.clipboardData?.getData("text")?.trim();
      if (!text) return;
      startPreview(text);
    };
    window.addEventListener("paste", onPaste);

    // Dev-only screenshot automation: Ctrl+Shift+P injects a fixture
    // video URL and triggers the preview flow (the L4 screenshot's
    // deterministic drive — keyboard simulation is unreliable for
    // WebView2's Chromium canvas; this shortcut is the deterministic
    // path). Inert without LUMICATCH_DEV_FIXTURES=1 (the fixture
    // adapter is not registered).
    const onDevInject = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.shiftKey && (event.key === "P" || event.key === "p")) {
        event.preventDefault();
        startPreview("https://fixture.local/video/demo");
      }
    };
    window.addEventListener("keydown", onDevInject);

    return () => {
      window.removeEventListener("paste", onPaste);
      window.removeEventListener("keydown", onDevInject);
    };
  }, [startPreview]);

  // — dev-only auto-preview/collect: when the URL carries `?preview=<url>`
  // or `?collect=<url>`, the page auto-triggers the preview (and for
  // `collect`, the collect after preview resolves) — the L4 screenshot
  // automation's deterministic drive.
  //
  // A ref guard prevents React Strict Mode's mount→cleanup→remount
  // cycle from firing the flow twice (two `startSingleWork` calls →
  // two duplicate run rows in the progress screenshot). The guard
  // fires the effect exactly once per page load, then clears the URL
  // parameter so a future Strict Mode remount finds nothing to do.
  const devAutoFired = useRef(false);
  useEffect(() => {
    if (typeof window === "undefined" || devAutoFired.current) return;
    const params = new URLSearchParams(window.location.search);
    const previewUrl = params.get("preview");
    const collectUrl = params.get("collect");
    if (!previewUrl && !collectUrl) return;
    devAutoFired.current = true;
    // Clear the query param so a Strict Mode remount or a manual
    // refresh does not re-trigger the flow.
    window.history.replaceState(null, "", window.location.pathname);
    if (previewUrl) {
      startPreview(previewUrl);
    } else if (collectUrl) {
      // Preview then collect: the preview resolves, the bar lands on
      // `previewed`, then startCollect fires with the card.
      previewWork(collectUrl)
        .then((card) => {
          dispatch({ type: "preview-resolved", url: collectUrl, card });
          startCollect(collectUrl, card);
        })
        .catch((error: { code?: string }) => {
          dispatch({ type: "preview-failed", url: collectUrl, code: error.code ?? "network" });
        });
    }
  }, [startPreview, startCollect]);

  // — the progress feed: the run_progress domain event, plus the
  // retained runs on mount (a page reopened mid-download shows its rows).
  useEffect(() => {
    let disposed = false;
    const promise = onRunProgress((snapshot) => {
      dispatch({ type: "progress", snapshot });
    });
    listWorkRuns().then((snapshots) => {
      if (disposed) return;
      for (const snapshot of snapshots) {
        dispatch({ type: "run-snapshot", snapshot });
      }
    });
    return () => {
      disposed = true;
      void promise.then((unlisten) => unlisten());
    };
  }, []);

  // — the naming preview (J1 step 2b): the engine's read-only path
  // computation, debounced behind the template edits.
  const namingSample = useMemo<NamingSample | null>(() => {
    const card = state.bar.kind === "previewed" ? state.bar.card : null;
    if (!card) return null;
    return {
      platform: card.platform,
      work_id: card.work_id,
      title: card.title,
      author_nickname: card.author_nickname,
      author_id: card.author_id,
      published_at: card.published_at,
    };
  }, [state.bar]);

  useEffect(() => {
    if (!state.drawerOpen) return;
    const template = state.options.naming_template;
    const timer = window.setTimeout(() => {
      previewNaming(template, namingSample)
        .then((preview) => {
          if (state.options.naming_template !== template) return;
          dispatch({ type: "naming-resolved", preview, errorCode: null });
        })
        .catch((error: { code?: string }) => {
          if (state.options.naming_template !== template) return;
          dispatch({
            type: "naming-resolved",
            preview: null,
            errorCode: error.code ?? "network",
          });
        });
    }, NAMING_PREVIEW_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [state.drawerOpen, state.options.naming_template, namingSample]);

  // — the smart bar's Enter (J1 step 2a: the ≤2-interaction success
  // judgment — paste + Enter): Enter on a previewed link collects with
  // the drawer's options; Enter on anything else previews it first.
  const handleEnter = useCallback(() => {
    const url = state.input.trim();
    if (state.bar.kind === "previewed" && state.bar.url === url) {
      startCollect(url, state.bar.card);
      return;
    }
    if (url) startPreview(url);
  }, [state.input, state.bar, startCollect, startPreview]);

  const activeRows = state.runs.filter((run) => !isTerminalStatus(run.status));
  const failedRows = state.runs.filter((run) => run.status.phase === "failed");
  const recentRuns = state.runs.filter((run) => run.status.phase === "done").reverse();
  const detailsRun = state.runs.find((run) => run.run_id === detailsRunId) ?? null;

  return (
    <section className="flex flex-1 flex-col overflow-y-auto">
      <div className="flex flex-col gap-4 p-6">
        {/* — the resident smart bar (IA §1) — */}
        <div className="flex flex-col gap-2">
          <div className="flex gap-2">
            <AppInput
              data-journey-input="true"
              value={state.input}
              placeholder={t("library.bar.placeholder")}
              aria-label={t("library.bar.placeholder")}
              onChange={(event) => dispatch({ type: "text-set", text: event.target.value })}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  handleEnter();
                }
              }}
              className="flex-1"
            />
            <AppButton
              variant="outline"
              onClick={() => dispatch({ type: "drawer-toggled" })}
              aria-expanded={state.drawerOpen}
            >
              {t("library.bar.options")}
            </AppButton>
          </div>

          {/* — the inline feedback area (E1 inline, never a dialog) — */}
          {state.bar.kind === "previewing" ? (
            <p className="text-muted-foreground flex items-center gap-1.5 text-sm">
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
              {t("library.bar.previewing")}
            </p>
          ) : null}
          {state.bar.kind === "rejected" ? (
            <p className="text-destructive text-sm" role="alert">
              {t(errorKey(state.bar.code))}
            </p>
          ) : null}

          {/* — the preview card (J1 step 1), inline below the bar — */}
          {state.bar.kind === "previewed" || state.bar.kind === "blocked" ? (
            <PreviewCardView
              card={state.bar.kind === "previewed" ? state.bar.card : null}
              blocked={state.bar.kind === "blocked"}
              url={state.bar.url}
              onCollect={() => {
                if (state.bar.kind === "previewed") {
                  startCollect(state.bar.url, state.bar.card);
                }
              }}
            />
          ) : null}

          {/* — the config drawer (J1 step 2b) — */}
          {state.drawerOpen ? <OptionsDrawer state={state} dispatch={dispatch} /> : null}
        </div>

        {/* — the in-progress entries (the preview cards this page turned
            into runs; the tasks page owns the full history in Phase 2) — */}
        {activeRows.length > 0 || failedRows.length > 0 ? (
          <div className="flex flex-col gap-2">
            {activeRows.map((run) => (
              <RunRow key={run.run_id} run={run} />
            ))}
            {failedRows.map((run) => (
              <FailedRow key={run.run_id} run={run} onRetry={() => startPreview(run.url)} />
            ))}
          </div>
        ) : null}

        {/* — the "recent additions" grid (M1: this session's landed
            works; the persisted library browse is Phase 2) — */}
        <div className="flex flex-col gap-3">
          <h2 className="text-sm font-semibold tracking-wide">{t("library.recent")}</h2>
          {recentRuns.length === 0 ? (
            <EmptyLibrary />
          ) : (
            <div className="grid grid-cols-[repeat(auto-fill,minmax(11rem,1fr))] gap-3">
              {recentRuns.map((run) => (
                <RecentCard key={run.run_id} run={run} onOpen={() => setDetailsRunId(run.run_id)} />
              ))}
            </div>
          )}
        </div>
      </div>

      {/* — the completion toasts (J1 step 3), corner stack — */}
      <div className="pointer-events-none fixed right-4 bottom-4 z-50 flex flex-col gap-2">
        {state.toasts.map((toast) => (
          <AppToast
            key={toast.toast_id}
            message={t("library.toast.collected", { title: toast.title })}
            actions={[
              ...(toast.dir
                ? [
                    {
                      label: t("library.toast.open_folder"),
                      onClick: () => {
                        void revealPath(toast.dir ?? "");
                      },
                    },
                  ]
                : []),
              {
                label: t("library.toast.view_details"),
                onClick: () => setDetailsRunId(toast.run_id),
              },
            ]}
            onDismiss={() => dispatch({ type: "toast-dismissed", toastId: toast.toast_id })}
          />
        ))}
      </div>

      {/* — the details view (view details, M1: the entry summary) — */}
      <DetailsDialog run={detailsRun} onClose={() => setDetailsRunId(null)} />
    </section>
  );
}

// ---------------------------------------------------------------------------
// The preview card
// ---------------------------------------------------------------------------

/** The preview card (J1 step 1 + E2): cover, title, author, type badge. */
function PreviewCardView({
  card,
  blocked,
  url,
  onCollect,
}: {
  card: PreviewCard | null;
  /** J1-E2: the degraded paid/DRM card — annotated, button disabled. */
  blocked: boolean;
  url: string;
  onCollect: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="bg-card text-card-foreground shadow-elevation-1 flex items-start gap-3 rounded-lg border p-3">
      {card?.cover_url ? (
        <img
          src={card.cover_url}
          alt=""
          className="bg-secondary h-20 w-20 shrink-0 rounded-md object-cover"
          loading="lazy"
        />
      ) : (
        <div className="bg-secondary h-20 w-20 shrink-0 rounded-md" aria-hidden="true" />
      )}
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        <div className="flex items-center gap-2">
          <AppBadge>{card ? t(typeKey(card.work_type)) : t("library.type.video")}</AppBadge>
          {blocked ? (
            <span className="text-destructive text-xs font-medium">
              {t("library.preview.paid_note")}
            </span>
          ) : null}
        </div>
        <p className="truncate text-sm font-medium">{card?.title?.trim() || url}</p>
        <p className="text-muted-foreground truncate text-xs">{card ? card.author_nickname : ""}</p>
        <div className="mt-1">
          <AppButton size="sm" disabled={blocked} onClick={onCollect}>
            {t("library.preview.collect")}
          </AppButton>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The config drawer
// ---------------------------------------------------------------------------

/** The config drawer (J1 step 2b): switches, quality, naming template,
 * the engine-computed path preview — edits are the session's snapshot
 * the next collect freezes. */
function OptionsDrawer({
  state,
  dispatch,
}: {
  state: JourneyState;
  dispatch: Dispatch<JourneyEvent>;
}) {
  const { t } = useTranslation();
  const switches = state.options.switches;
  const qualityOptions: AppSelectOption[] = QUALITY_VALUES.map((value) => ({
    value,
    label: value === "highest" ? t("library.drawer.quality_highest") : value,
  }));
  const setSwitch = (key: keyof typeof switches, value: boolean) => {
    dispatch({
      type: "options-changed",
      options: { ...state.options, switches: { ...switches, [key]: value } },
    });
  };

  const filePreview = state.namingPreview
    ? [
        switches.video ? `${state.namingPreview.work_base}.mp4` : null,
        switches.cover ? `${state.namingPreview.work_base}_cover.jpg` : null,
        switches.music ? `${state.namingPreview.work_base}_music.mp3` : null,
        switches.avatar ? `${state.namingPreview.work_base}_avatar.jpg` : null,
        switches.metadata_json ? `${state.namingPreview.work_base}_data.json` : null,
      ].filter((name): name is string => name !== null)
    : [];

  return (
    <div className="bg-card text-card-foreground flex flex-col gap-4 rounded-lg border p-4">
      <div className="flex flex-col gap-2">
        {SWITCH_ROWS.map((row) => (
          <label key={row.key} className="flex items-center justify-between gap-4 text-sm">
            <span>{t(row.labelKey)}</span>
            <AppSwitch
              checked={switches[row.key]}
              onCheckedChange={(checked) => setSwitch(row.key, checked)}
            />
          </label>
        ))}
      </div>
      <label className="flex flex-col gap-1.5 text-sm">
        <span>{t("library.drawer.quality")}</span>
        <AppSelect
          options={qualityOptions}
          value={state.options.quality}
          onChange={(event) => {
            dispatch({
              type: "options-changed",
              options: { ...state.options, quality: event.target.value },
            });
          }}
          className="w-48"
        />
      </label>
      <label className="flex flex-col gap-1.5 text-sm">
        <span>{t("library.drawer.template")}</span>
        <AppInput
          value={state.options.naming_template}
          aria-label={t("library.drawer.template")}
          invalid={state.namingError === "invalid_naming_template"}
          onChange={(event) => {
            dispatch({
              type: "options-changed",
              options: { ...state.options, naming_template: event.target.value },
            });
          }}
        />
      </label>
      <div className="flex flex-col gap-1 text-xs">
        <span className="text-muted-foreground">{t("library.drawer.naming_preview")}</span>
        {state.namingError === "invalid_naming_template" ? (
          <span className="text-destructive" role="alert">
            {t("errors.invalid_naming_template")}
          </span>
        ) : state.namingPreview ? (
          <>
            <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono whitespace-nowrap text-ellipsis">
              {state.namingPreview.relative_path}
            </code>
            {filePreview.length > 0 ? (
              <span className="text-muted-foreground">{filePreview.join(" · ")}</span>
            ) : null}
          </>
        ) : null}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The in-progress entries
// ---------------------------------------------------------------------------

/** One in-progress run row: the byte progress bar + counts (FB 1.1). */
function RunRow({ run }: { run: RunView }) {
  const { t } = useTranslation();
  const status = run.status;
  const fraction = progressFraction(status);
  return (
    <div className="bg-card text-card-foreground flex flex-col gap-2 rounded-lg border p-3">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate text-sm font-medium">{runDisplayName(run)}</p>
        <AppBadge tone="muted">
          {status.phase === "downloading"
            ? t("library.run.phase_downloading", { index: status.index, count: status.count })
            : status.phase in PHASE_KEYS
              ? t(PHASE_KEYS[status.phase as keyof typeof PHASE_KEYS])
              : ""}
        </AppBadge>
      </div>
      <AppProgress value={fraction} />
      {status.phase === "downloading" ? (
        <p className="text-muted-foreground text-xs">
          {status.total !== null
            ? `${formatBytes(status.downloaded)} / ${formatBytes(status.total)}`
            : formatBytes(status.downloaded)}
        </p>
      ) : null}
    </div>
  );
}

/** One failed run row: the red reason inline + the retry entry. */
function FailedRow({ run, onRetry }: { run: RunView; onRetry: () => void }) {
  const { t } = useTranslation();
  const code = run.status.phase === "failed" ? run.status.code : "network";
  return (
    <div className="border-destructive/40 bg-card text-card-foreground flex flex-col gap-2 rounded-lg border p-3">
      <div className="flex items-center justify-between gap-3">
        <p className="truncate text-sm font-medium">{runDisplayName(run)}</p>
        <AppBadge tone="danger">{t("library.run.failed")}</AppBadge>
      </div>
      <p className="text-destructive text-xs" role="alert">
        {t(errorKey(code))}
      </p>
      <div>
        <AppButton variant="outline" size="sm" onClick={onRetry}>
          {t("library.run.retry")}
        </AppButton>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The recent grid + empty state
// ---------------------------------------------------------------------------

/** One landed work card in the "recent additions" grid. */
function RecentCard({ run, onOpen }: { run: RunView; onOpen: () => void }) {
  const { t } = useTranslation();
  const card = run.card;
  return (
    <button
      type="button"
      onClick={onOpen}
      className="bg-card text-card-foreground shadow-elevation-1 hover:bg-accent/50 flex flex-col gap-2 rounded-lg border p-2 text-left transition-colors"
    >
      {card?.cover_url ? (
        <img
          src={card.cover_url}
          alt=""
          className="bg-secondary aspect-square w-full rounded-md object-cover"
          loading="lazy"
        />
      ) : (
        <div className="bg-secondary aspect-square w-full rounded-md" aria-hidden="true" />
      )}
      <p className="line-clamp-2 text-sm leading-snug font-medium">{runDisplayName(run)}</p>
      <div className="flex items-center justify-between gap-1">
        <span className="text-muted-foreground truncate text-xs">
          {card?.author_nickname ?? ""}
        </span>
        {card ? <AppBadge>{t(typeKey(card.work_type))}</AppBadge> : null}
      </div>
    </button>
  );
}

/** The empty-library state (feedback §3): one guidance line + the
 * supported link formats — no illustration stacks. */
function EmptyLibrary() {
  const { t } = useTranslation();
  return (
    <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
      <p className="text-sm font-medium">{t("library.empty.title")}</p>
      <p className="text-muted-foreground text-sm">{t("library.empty.guidance")}</p>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The details dialog (view details, M1: the summary)
// ---------------------------------------------------------------------------

function DetailsDialog({ run, onClose }: { run: RunView | null; onClose: () => void }) {
  const { t } = useTranslation();
  if (!run || run.status.phase !== "done") return null;
  const status = run.status;
  const card = run.card;
  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent>
        <AppDialogHeader>
          <AppDialogTitle>{runDisplayName(run)}</AppDialogTitle>
          <AppDialogDescription>
            {card ? `${card.author_nickname} · ${t(typeKey(card.work_type))}` : run.url}
          </AppDialogDescription>
        </AppDialogHeader>
        <div className="flex flex-col gap-3 text-sm">
          <div className="flex items-center gap-2">
            {run.outcome ? (
              <AppBadge tone="muted">{t(registerKey(run.outcome.register))}</AppBadge>
            ) : null}
            {run.outcome?.actual_quality ? (
              <AppBadge tone="muted">{run.outcome.actual_quality}</AppBadge>
            ) : null}
            {run.outcome?.watermarked ? (
              <AppBadge tone="muted">{t("library.details.watermarked")}</AppBadge>
            ) : null}
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-muted-foreground text-xs">{t("library.details.files")}</span>
            {status.files.map((file) => (
              <div key={file.path} className="flex items-center justify-between gap-3 text-xs">
                <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono whitespace-nowrap text-ellipsis">
                  {file.path}
                </code>
                <span className="text-muted-foreground shrink-0">{formatBytes(file.size)}</span>
              </div>
            ))}
          </div>
        </div>
        <AppDialogFooter>
          <AppButton variant="outline" onClick={onClose}>
            {t("actions.close")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
