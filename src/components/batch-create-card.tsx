import { ChevronDownIcon, LoaderCircleIcon } from "lucide-react";
import { useRef, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import { AppSwitch } from "@/components/app/app-switch";
import { ActivationGatePrompt, NeedsActivationMark } from "@/components/activation-gate";
import { SchedulePicker } from "@/components/schedule-picker";
import { errorKey, SWITCH_ROWS } from "@/lib/journey-copy";
import { isVariantProbe, type SmartBarState } from "@/lib/journey-state";
import { pickerTrigger } from "@/lib/schedule-picker";
import { tablistNextIndex } from "@/lib/tablist-nav";
import type { DownloadOptions, ListingProbe, ModeProbe, NamingPreview } from "@/lib/acquisition";
import { cn } from "@/lib/utils";

// The J2 batch creation card (T 2.6): the author/variant info card the
// smart bar grows under itself when a pasted link parses to a listing
// target (an author/collection/music-page link routes to the J2 author card —
// the smart bar's second form; the J1 preview card stays the single-work
// link's own form). The card is the J2 journey's steps 1–4 surface:
//
// - the author header (avatar/nickname/bio) or the variant header (badge +
//   the page id) — step 1;
// - the mode tabs (posts/likes/collections), refused modes greyed with their
//   reason (J2-E2: not public — greyed out with the cause) — step 2;
// - the advanced options drawer, collapsed by default (content switches /
//   time range / count cap / naming preview — no information overload) — step 3;
// - the create action with its FB-03 busy state — step 4 (the page owns
//   the IPC; this card only reports state and raise intents).
//
// T 3.8 adds J5's "scheduled incremental" lane between the drawer and the create
// action: the switch (J5 step 1) expands the schedule picker (the mode
// cards + presets + custom with TSK-01's floor); the create action's
// meaning flips with it — "create archive task" (manual, unchanged) when off,
// "save as scheduled task" (the scheduled save) when on. The manual behavior
// never regresses: the switch defaults off.
//
// T U.13 (UX-R1-15a) completes the mode tabs' keyboard contract: the
// tablist roves its tabindex on the selected tab and answers the arrow
// keys (plus Home/End) through the pure `lib/tablist-nav` core — the
// APG tabs pattern, automatic activation (an arrow both moves focus
// and selects). UX-R1-15b (the author card's work-count context line)
// is registered NOT DONE: the J2 probe response chain carries no
// work-count field — `AuthorProfile`/`AuthorMeta` (contract.rs) hold
// only the id/nickname/avatar/bio quad, the douyin listing translation
// reads `aweme_list`/`has_more`/`max_cursor` only (no `aweme_count`),
// and `PageBatch` is items-only — no field to render and no extra
// request may be invented (the probe's own response is the boundary).
//
// No progress anywhere: the probe and the create are sub-3s operations
// (spinner-level feedback, FB 1.1) — the run's progress is the task
// center's surface (T 2.7), never this card's.

/** The card's author-header payload (the probe's own shapes). */
type AuthorBar = Extract<SmartBarState, { kind: "author-card" }>;

/** Which locale key a mode tab's label is (the UL #20 ListMode terms:
 * posts/likes/collections — the browse filters' own keys, one spelling). */
function modeLabelKey(
  kind: string,
): "library.browse.mode_post" | "library.browse.mode_like" | "library.browse.mode_collect" {
  switch (kind) {
    case "author_likes":
      return "library.browse.mode_like";
    case "author_collections":
      return "library.browse.mode_collect";
    // author_posts and both variant codes (collection/music_page) are
    // the posts caliber — the variant link's single tab is the works tab
    // over its own listing.
    default:
      return "library.browse.mode_post";
  }
}

/** The variant header's badge key (collection / music page). */
function variantLabelKey(
  kind: string,
): "library.batch.variant.collection" | "library.batch.variant.music_page" {
  return kind === "music_page"
    ? "library.batch.variant.music_page"
    : "library.batch.variant.collection";
}

export interface BatchCreateCardProps {
  /** The bar's J2 card state (probe + selection + drawer + create). */
  bar: AuthorBar;
  /** The session options the advanced drawer edits (the create's snapshot). */
  options: DownloadOptions;
  /** The drawer's naming preview (the page's engine-computed answer). */
  namingPreview: NamingPreview | null;
  /** The naming preview's failure code, when the template is rejected. */
  namingError: string | null;
  /** A mode tab was clicked. */
  onSelectMode: (kind: string) => void;
  /** The advanced drawer toggled. */
  onToggleDrawer: () => void;
  /** The drawer edited the session options. */
  onOptionsChange: (options: DownloadOptions) => void;
  /** The "scheduled incremental" switch toggled (J5 step 1). */
  onToggleSchedule: () => void;
  /** A schedule mode card was clicked (J5 steps 1–2). */
  onScheduleModeSelect: (mode: "interval" | "idle") => void;
  /** A schedule preset card was clicked (J5 step 2). */
  onSchedulePresetSelect: (secs: number) => void;
  /** The schedule custom input changed. */
  onScheduleCustomInput: (value: string) => void;
  /** The create action was clicked (step 4 — manual or scheduled by the switch). */
  onCreate: () => void;
}

export function BatchCreateCard({
  bar,
  options,
  namingPreview,
  namingError,
  onSelectMode,
  onToggleDrawer,
  onOptionsChange,
  onToggleSchedule,
  onScheduleModeSelect,
  onSchedulePresetSelect,
  onScheduleCustomInput,
  onCreate,
}: BatchCreateCardProps) {
  const { t } = useTranslation();
  const probe = bar.probe;
  const variant = isVariantProbe(probe);
  const refusedModes = probe.modes.filter((mode) => mode.refusal !== null);
  const scheduled = bar.schedule !== null;
  const scheduleReady = bar.schedule === null || pickerTrigger(bar.schedule) !== null;

  // — UX-R1-15a (T U.13): the tabs' keyboard contract. The roving order
  // is the enabled (non-refused) tabs only — a refused tab is disabled
  // and never focusable, so it never joins the arrow walk. The arrow
  // outcome lands through the pure `lib/tablist-nav` core (automatic
  // activation: one arrow both moves the DOM focus and selects).
  const tabsRef = useRef<HTMLDivElement>(null);
  const enabledKinds = probe.modes.filter((mode) => mode.refusal === null).map((mode) => mode.kind);
  const handleTabsKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const next = tablistNextIndex(
      event.key,
      enabledKinds.indexOf(bar.selectedMode ?? ""),
      enabledKinds.length,
    );
    if (next === null) return;
    event.preventDefault();
    const kind = enabledKinds[next];
    onSelectMode(kind);
    tabsRef.current
      ?.querySelector<HTMLButtonElement>(`[data-batch-tab="${CSS.escape(kind)}"]`)
      ?.focus();
  };

  return (
    <div
      data-batch-card="true"
      className="bg-card text-card-foreground shadow-elevation-1 flex flex-col gap-3 rounded-lg border p-3"
    >
      <BatchTargetHeader probe={probe} variant={variant} />

      {/* — the mode tabs (J2 step 2): posts/likes/collections, refused ones
          greyed with their reason below (never a dialog). UX-R1-15a
          (T U.13): the tablist carries the keyboard contract (the
          arrows/Home/End rove the focus + selection through
          `lib/tablist-nav`; the refused tabs never join the roving
          order). — */}
      <div
        className="flex flex-col gap-1.5"
        role="tablist"
        aria-label={t("library.batch.modes")}
        ref={tabsRef}
        onKeyDown={handleTabsKeyDown}
      >
        <div className="flex gap-1.5">
          {probe.modes.map((mode) => (
            <ModeTab
              key={mode.kind}
              mode={mode}
              selected={bar.selectedMode === mode.kind}
              onSelect={onSelectMode}
            />
          ))}
        </div>
        {refusedModes.map((mode) => (
          <p key={mode.kind} className="text-muted-foreground text-xs">
            {t(modeLabelKey(mode.kind))}
            {" · "}
            <span className="text-destructive" role="alert">
              {t(errorKey(mode.refusal ?? "network"))}
            </span>
          </p>
        ))}
      </div>

      {/* — the advanced options drawer (J2 step 3), collapsed by
          default (no information overload) — */}
      <div className="flex flex-col gap-2">
        <AppButton
          variant="ghost"
          size="sm"
          className="h-auto px-1.5 py-1 text-xs"
          aria-expanded={bar.drawerOpen}
          data-batch-advanced="true"
          onClick={onToggleDrawer}
        >
          <ChevronDownIcon
            className={cn("size-3.5 transition-transform", bar.drawerOpen && "rotate-180")}
            aria-hidden="true"
          />
          {t("library.batch.advanced")}
        </AppButton>
        {bar.drawerOpen ? (
          <BatchOptionsPanel
            options={options}
            namingPreview={namingPreview}
            namingError={namingError}
            onOptionsChange={onOptionsChange}
          />
        ) : null}
      </div>

      {/* — the "scheduled incremental" lane (J5 step 1, T 3.8): the switch expands
          the schedule picker below; the create action's meaning flips
          with it — the manual create (create archive task) never regresses
          while the switch is off. — */}
      <div className="flex flex-col gap-2">
        <label className="text-muted-foreground flex items-center gap-2 text-xs">
          <AppSwitch
            data-batch-schedule-toggle="true"
            checked={scheduled}
            onCheckedChange={() => onToggleSchedule()}
          />
          <span className="font-medium">{t("library.batch.scheduled")}</span>
        </label>
        {bar.schedule ? (
          <div className="bg-secondary/30 rounded-md border p-2">
            <SchedulePicker
              state={bar.schedule}
              onModeSelect={onScheduleModeSelect}
              onPresetSelect={onSchedulePresetSelect}
              onCustomInput={onScheduleCustomInput}
            />
          </div>
        ) : null}
      </div>

      {bar.createError !== null ? (
        <p className="text-destructive text-xs" role="alert">
          <ActivationGatePrompt code={bar.createError} />
        </p>
      ) : null}
      <div className="flex items-center gap-2">
        {/* T 4.6 (FR-SH-09, A5): a listing target needs activation — the
            marker is visible while the gate is closed. */}
        <NeedsActivationMark dataAttr="batch-create" />
        <AppButton
          size="sm"
          disabled={bar.selectedMode === null || bar.creating || !scheduleReady}
          data-batch-create="true"
          onClick={onCreate}
        >
          {bar.creating ? (
            <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
          ) : null}
          {bar.creating
            ? t("library.batch.creating")
            : scheduled
              ? t("library.batch.save_scheduled")
              : t("library.batch.create")}
        </AppButton>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The target header (step 1)
// ---------------------------------------------------------------------------

/** The card's header: the author info card (avatar/nickname/bio) for
 * author links, or the variant badge + page id for collection/music-page links. */
function BatchTargetHeader({ probe, variant }: { probe: ListingProbe; variant: boolean }) {
  const { t } = useTranslation();
  if (variant) {
    return (
      <div className="flex items-center gap-2">
        <AppBadge>{t(variantLabelKey(probe.modes[0].kind))}</AppBadge>
        <p className="truncate text-sm font-medium">{probe.reference_id}</p>
      </div>
    );
  }
  const author = probe.author;
  return (
    <div className="flex items-start gap-3">
      {author?.avatar_url ? (
        <img
          src={author.avatar_url}
          alt=""
          className="bg-secondary h-12 w-12 shrink-0 rounded-full object-cover"
          loading="lazy"
        />
      ) : (
        <div className="bg-secondary h-12 w-12 shrink-0 rounded-full" aria-hidden="true" />
      )}
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <p className="truncate text-sm font-medium">
          {author?.nickname?.trim() || probe.reference_id}
        </p>
        {author?.bio?.trim() ? (
          <p className="text-muted-foreground line-clamp-2 text-xs">{author.bio}</p>
        ) : null}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// The mode tabs (step 2)
// ---------------------------------------------------------------------------

/** One mode tab: the selected tab carries the primary tone; a refused
 * mode (J2-E2) is disabled — its reason renders beneath the row.
 * UX-R1-15a (T U.13): the full tab semantics — `role="tab"` +
 * `aria-selected` + the roving tabindex (the selected tab is the
 * single tab stop; the arrows move focus inside the tablist — see the
 * tablist's own keydown wiring). No `aria-controls` is set: the tabs
 * drive no per-tab panel (the selection feeds the create action's
 * snapshot — one surface, not N panels), and the APG reserves the
 * attribute for a controlled panel. */
function ModeTab({
  mode,
  selected,
  onSelect,
}: {
  mode: ModeProbe;
  selected: boolean;
  onSelect: (kind: string) => void;
}) {
  const { t } = useTranslation();
  const refused = mode.refusal !== null;
  return (
    <button
      type="button"
      role="tab"
      aria-selected={selected}
      tabIndex={selected ? 0 : -1}
      disabled={refused}
      data-batch-tab={mode.kind}
      onClick={() => onSelect(mode.kind)}
      className={cn(
        "rounded-md border px-2.5 py-1 text-xs font-medium transition-colors",
        selected
          ? "bg-primary text-primary-foreground border-primary"
          : "bg-background text-foreground hover:bg-accent",
        refused && "text-muted-foreground cursor-not-allowed opacity-60 hover:bg-background",
      )}
    >
      {t(modeLabelKey(mode.kind))}
    </button>
  );
}

// ---------------------------------------------------------------------------
// The advanced options drawer (step 3)
// ---------------------------------------------------------------------------

/** Formats one epoch-second bound as the date input's `yyyy-mm-dd`
 * (local calendar — the user picks local days); `""` when unbounded. */
function dateInputValue(epoch: number | null): string {
  if (epoch === null) return "";
  const date = new Date(epoch * 1000);
  const month = `${date.getMonth() + 1}`.padStart(2, "0");
  const day = `${date.getDate()}`.padStart(2, "0");
  return `${date.getFullYear()}-${month}-${day}`;
}

/** One date-input day's local midnight, as epoch seconds; `null` when
 * the input is empty (unbounded). */
function dayStart(value: string): number | null {
  if (!value) return null;
  const parsed = new Date(`${value}T00:00:00`);
  return Number.isNaN(parsed.getTime()) ? null : Math.floor(parsed.getTime() / 1000);
}

/** One date-input day's local end (23:59:59), as epoch seconds. */
function dayEnd(value: string): number | null {
  const start = dayStart(value);
  return start === null ? null : start + 86_399;
}

/** The advanced options drawer (J2 step 3): the content switches, the
 * time range, the count cap, and the naming preview — the session
 * options the create freezes (the ListingFilters fields, aligned with T 2.2). */
function BatchOptionsPanel({
  options,
  namingPreview,
  namingError,
  onOptionsChange,
}: {
  options: DownloadOptions;
  namingPreview: NamingPreview | null;
  namingError: string | null;
  onOptionsChange: (options: DownloadOptions) => void;
}) {
  const { t } = useTranslation();
  const switches = options.switches;
  const listing = options.listing;
  const setSwitch = (key: keyof typeof switches, value: boolean) => {
    onOptionsChange({
      ...options,
      switches: { ...switches, [key]: value },
    });
  };
  const setListing = (filters: DownloadOptions["listing"]) => {
    onOptionsChange({ ...options, listing: filters });
  };

  const filePreview = namingPreview
    ? [
        switches.video ? `${namingPreview.work_base}.mp4` : null,
        switches.cover ? `${namingPreview.work_base}_cover.jpg` : null,
        switches.music ? `${namingPreview.work_base}_music.mp3` : null,
        switches.avatar ? `${namingPreview.work_base}_avatar.jpg` : null,
        switches.metadata_json ? `${namingPreview.work_base}_data.json` : null,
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

      {/* — the time range (FR-DL-02): local calendar days, an
          empty input leaves that bound unbounded — */}
      <div className="flex items-center gap-3 text-sm">
        <span className="shrink-0">{t("library.batch.range")}</span>
        <AppInput
          type="date"
          className="h-8 w-36 text-xs"
          aria-label={t("library.batch.range_since")}
          value={dateInputValue(listing.since)}
          onChange={(event) => setListing({ ...listing, since: dayStart(event.target.value) })}
        />
        <span aria-hidden="true">-</span>
        <AppInput
          type="date"
          className="h-8 w-36 text-xs"
          aria-label={t("library.batch.range_until")}
          value={dateInputValue(listing.until)}
          onChange={(event) => setListing({ ...listing, until: dayEnd(event.target.value) })}
        />
      </div>

      {/* — the count cap: empty = no cap; the engine stops
          discovery once that many in-scope works are found — */}
      <label className="flex items-center gap-3 text-sm">
        <span className="shrink-0">{t("library.batch.max_works")}</span>
        <AppInput
          type="number"
          min={1}
          className="h-8 w-24 text-xs"
          aria-label={t("library.batch.max_works")}
          value={listing.max_works ?? ""}
          onChange={(event) => {
            const text = event.target.value.trim();
            if (!text) {
              setListing({ ...listing, max_works: null });
              return;
            }
            const parsed = Number(text);
            setListing({
              ...listing,
              max_works: Number.isFinite(parsed) && parsed >= 1 ? Math.floor(parsed) : null,
            });
          }}
        />
      </label>

      {/* — the naming preview: the engine's read-only path computation —
          the author and mode layers are the target's own (the work layer
          is a representative sample; each discovered work lands under
          the previewed directory) — */}
      <div className="flex flex-col gap-1 text-xs" data-batch-naming="true">
        <span className="text-muted-foreground">{t("library.drawer.naming_preview")}</span>
        {namingError !== null ? (
          <span className="text-destructive" role="alert">
            {t(errorKey(namingError))}
          </span>
        ) : namingPreview ? (
          <>
            <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono whitespace-nowrap text-ellipsis">
              {namingPreview.relative_path}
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
