import { CheckIcon, LoaderCircleIcon, RotateCcwIcon, UsersRoundIcon } from "lucide-react";
import { useTranslation } from "react-i18next";

import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { AppInput } from "@/components/app/app-input";
import { ActivationGatePrompt, NeedsActivationMark } from "@/components/activation-gate";
import { errorKey } from "@/lib/journey-copy";
import {
  canLoadMore,
  selectedCount,
  showingLoadFailure,
  showingSkeleton,
  showingTrueEmpty,
  visibleAuthors,
  type FollowingSelectionState,
} from "@/lib/following-state";
import type { FollowedAuthor } from "@/lib/acquisition";
import { cn } from "@/lib/utils";

// The J7 following-selection dialog (T 3.5 / FR-DL-07): the account
// card's following-list entry's surface — the paged author grid (paged pull:
// avatar/nickname/bio), the local search filter, the checked set, the J7-E
// login-expiry banner, and the bottom floating bar (N selected · Create
// archive tasks). The behavior lives in the pure reducer
// (`src/lib/following-state.ts`); this component is thin presentation
// (state in, intents out) — the page owns the IPC.
//
// - FB-02: the first page's skeleton (pulse cards, replaced in place —
//   skeleton, not a spinner), the load-more face a spinner row;
// - J7-E: the banner keeps the loaded grid and the selection (the
//   loaded data stays — never a white screen); its re-login entry
//   reuses the account card's own recovery lane;
// - T U.11 (feedback #5): an initial-pull failure renders the error
//   card (the honest rate_limited/sign_failure copy) with a retry
//   entry, and HIDES the search box — a "search nickname or ID"
//   affordance over a dead pull told users to hand-type what the API
//   should have fetched. The search shows only once data exists (or
//   a true-empty pull proved the list is genuinely empty — the two
//   empty branches' split);
// - J7 step 3's wording is the journey table's own: the bar reads
//   "N selected · Create archive tasks" (the create action's label).
//
// No progress bars anywhere: a page pull is a sub-3s spinner-level
// operation (FB 1.1).

/** The dialog's props: the reducer's state in, intents out. */
export interface FollowingSelectDialogProps {
  /** The selection state (the page's reducer). */
  state: FollowingSelectionState;
  /** A card's checkbox toggled (J7 step 3). */
  onToggle: (authorId: string) => void;
  /** The search box changed (J7 step 2). */
  onSearch: (value: string) => void;
  /** The load-more button clicked (J7 step 2's incremental loading). */
  onLoadMore: () => void;
  /** T U.11 — the error card's retry entry clicked (a fresh page-1
   * pull after an initial-pull failure). */
  onRetry: () => void;
  /** The create action clicked (J7 step 4). */
  onCreate: () => void;
  /** The banner's re-login entry clicked (J7-E's recovery). */
  onRelogin: () => void;
  /** The dialog's X / overlay close. */
  onClose: () => void;
}

export function FollowingSelectDialog({
  state,
  onToggle,
  onSearch,
  onLoadMore,
  onRetry,
  onCreate,
  onRelogin,
  onClose,
}: FollowingSelectDialogProps) {
  const { t } = useTranslation();
  const open = state.accountId !== null;
  const visible = visibleAuthors(state);
  const selected = selectedCount(state);
  const skeleton = showingSkeleton(state);
  const more = canLoadMore(state);
  // T U.11's two empty branches: a failed initial pull (error card,
  // search hidden) vs a genuinely empty list (search kept — the pull
  // succeeded, the list is just empty).
  const pullFailed = showingLoadFailure(state);
  const trueEmpty = showingTrueEmpty(state);
  // The search shows only when it means something: pages loaded (the
  // local filter over the arrived set) or a proven-empty pull. A
  // failed pull hides it (feedback #5's misleading affordance).
  const searchVisible = !pullFailed && (state.authors.length > 0 || trueEmpty);

  return (
    <AppDialog open={open} onOpenChange={(changed) => (!changed ? onClose() : undefined)}>
      <AppDialogContent className="flex max-h-[85vh] flex-col sm:max-w-3xl">
        <AppDialogHeader>
          <AppDialogTitle>{t("accounts.following.title")}</AppDialogTitle>
          <AppDialogDescription>
            {t("accounts.following.description", { label: state.accountLabel ?? "" })}
          </AppDialogDescription>
        </AppDialogHeader>

        {/* — J7-E: the login-expiry banner. The loaded grid and the
            selection stay (the loaded data is kept); the walk stops until the
            re-login recovery. Never a modal. — */}
        {state.loginExpired ? (
          <div
            className="border-destructive/40 bg-destructive/5 text-destructive flex flex-wrap items-center gap-x-3 gap-y-1 rounded-md border p-2 text-sm"
            role="alert"
            data-following-expired="true"
          >
            <span className="min-w-0 flex-1">{t("accounts.following.login_expired")}</span>
            <AppButton size="sm" onClick={onRelogin} data-following-relogin="true">
              {t("accounts.following.relogin")}
            </AppButton>
          </div>
        ) : null}

        {/* — T U.11 (feedback #5): the initial-pull failure's error card —
            the honest failure copy (rate_limited/sign_failure's risk-control
            wording) plus the retry entry. The search box is HIDDEN here: it
            told users to hand-type what the pull should have fetched. — */}
        {pullFailed ? (
          <div
            className="border-destructive/40 bg-destructive/5 text-destructive flex flex-col gap-2 rounded-md border p-3 text-sm"
            role="alert"
            data-following-error={state.loadError}
          >
            <p className="min-w-0 flex-1">{t(errorKey(state.loadError ?? "unknown"))}</p>
            <div className="flex items-center justify-end">
              <AppButton
                size="sm"
                onClick={onRetry}
                data-following-retry="true"
                disabled={state.opening}
              >
                <RotateCcwIcon className="size-3.5" aria-hidden />
                {t("accounts.following.retry")}
              </AppButton>
            </div>
          </div>
        ) : null}

        {/* — J7 step 2: the local search over the loaded set (hidden on a
            failed initial pull — T U.11) — */}
        {searchVisible ? (
          <AppInput
            value={state.search}
            onChange={(event) => onSearch(event.target.value)}
            placeholder={t("accounts.following.search_placeholder")}
            aria-label={t("accounts.following.search_aria")}
            className="h-8"
            data-following-search="true"
          />
        ) : null}

        {/* — the grid: skeleton / the failure card's body / cards / empty faces — */}
        <div
          className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto pr-1"
          data-following-grid="true"
        >
          {skeleton ? (
            <FollowingSkeleton />
          ) : pullFailed ? (
            // The pull failed before anything landed — the error card
            // above owns the message; the grid area stays an empty
            // placeholder so the layout keeps its height (no
            // misleading "no authors" copy here).
            <div data-following-failed-body="true" className="min-h-24" />
          ) : state.loadError ? (
            <p
              className="text-destructive p-2 text-sm"
              role="alert"
              data-following-error={state.loadError}
            >
              {t(errorKey(state.loadError))}
            </p>
          ) : visible.length === 0 ? (
            <p className="text-muted-foreground p-2 text-sm" data-following-empty="true">
              {state.authors.length === 0
                ? t("accounts.following.empty")
                : t("accounts.following.no_match")}
            </p>
          ) : (
            <div className="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-2">
              {visible.map((author) => (
                <AuthorCard
                  key={author.profile.author_id}
                  author={author}
                  checked={state.selected.has(author.profile.author_id)}
                  onToggle={() => onToggle(author.profile.author_id)}
                />
              ))}
            </div>
          )}

          {/* — incremental loading: the load-more face (spinner row in flight, the
              end note past the last page) — */}
          {state.loadingMore ? (
            <p
              className="text-muted-foreground flex items-center justify-center gap-2 py-2 text-xs"
              data-following-loading-more="true"
            >
              <LoaderCircleIcon className="size-3.5 animate-spin" aria-hidden />
              {t("accounts.following.loading_more")}
            </p>
          ) : more ? (
            <div className="flex justify-center py-1">
              <AppButton
                variant="outline"
                size="sm"
                onClick={onLoadMore}
                data-following-load-more="true"
              >
                {t("accounts.following.load_more")}
              </AppButton>
            </div>
          ) : state.cursor === null && state.authors.length > 0 && !state.loginExpired ? (
            <p className="text-muted-foreground py-2 text-center text-xs" data-following-end="true">
              {t("accounts.following.end")}
            </p>
          ) : null}
        </div>

        {/* — J7 step 3's bottom floating bar: N selected · Create archive tasks — */}
        <div
          className="bg-card/95 sticky bottom-0 flex items-center gap-3 rounded-md border p-2"
          data-following-bar="true"
        >
          <span className="text-muted-foreground min-w-0 flex-1 truncate text-sm">
            {t("accounts.following.selected", { count: selected })}
          </span>
          {/* T 4.6 (FR-SH-09, A5): the expansion is a listing target —
              the marker is visible while the gate is closed. */}
          <NeedsActivationMark dataAttr="following-create" />
          <AppButton
            size="sm"
            onClick={onCreate}
            disabled={selected === 0 || state.creating}
            data-following-create="true"
          >
            {state.creating ? (
              <LoaderCircleIcon className="size-3.5 animate-spin" aria-hidden />
            ) : (
              <UsersRoundIcon className="size-3.5" aria-hidden />
            )}
            {t("accounts.following.create")}
          </AppButton>
        </div>

        {/* — the create refusal, inline above the bar — */}
        {state.createError ? (
          <p
            className="text-destructive text-sm"
            role="alert"
            data-following-create-error={state.createError}
          >
            <ActivationGatePrompt code={state.createError} />
          </p>
        ) : null}
      </AppDialogContent>
    </AppDialog>
  );
}

/** One author card (J7 step 1's grid entry): the avatar/nickname/bio
 * triple plus the check state — the whole card toggles. */
function AuthorCard({
  author,
  checked,
  onToggle,
}: {
  author: FollowedAuthor;
  checked: boolean;
  onToggle: () => void;
}) {
  const { profile } = author;
  return (
    <button
      type="button"
      onClick={onToggle}
      aria-pressed={checked}
      aria-label={profile.nickname}
      data-following-author={profile.author_id}
      data-following-checked={checked ? "true" : "false"}
      className={cn(
        "bg-card text-card-foreground flex w-full flex-col items-start gap-1.5 rounded-lg border p-2 text-left transition-colors",
        "hover:bg-accent/50 focus-visible:outline-none",
        checked && "border-primary bg-primary/5",
      )}
    >
      <div className="flex w-full items-start gap-2">
        {profile.avatar_url ? (
          <img
            src={profile.avatar_url}
            alt=""
            className="bg-secondary h-10 w-10 shrink-0 rounded-full object-cover"
            loading="lazy"
          />
        ) : (
          <div className="bg-secondary h-10 w-10 shrink-0 rounded-full" aria-hidden="true" />
        )}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <p className="truncate text-sm font-medium">{profile.nickname.trim()}</p>
          {profile.bio?.trim() ? (
            <p className="text-muted-foreground line-clamp-2 text-xs">{profile.bio}</p>
          ) : null}
        </div>
        {checked ? (
          <span className="bg-primary text-primary-foreground flex size-5 shrink-0 items-center justify-center rounded-full">
            <CheckIcon className="size-3" aria-hidden />
          </span>
        ) : null}
      </div>
    </button>
  );
}

/** The first page's skeleton (FB-02): pulse cards — avatar circle,
 * name line, bio line — replaced in place when the page lands. */
function FollowingSkeleton() {
  const { t } = useTranslation();
  return (
    <div
      role="status"
      aria-label={t("accounts.following.skeleton_label")}
      data-following-skeleton="true"
      className="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-2"
    >
      {Array.from({ length: 8 }, (_, index) => (
        <div key={index} className="bg-card flex items-start gap-2 rounded-lg border p-2">
          <div className="bg-secondary animate-pulse h-10 w-10 shrink-0 rounded-full" />
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <div className="bg-secondary animate-pulse h-4 w-4/5 rounded" />
            <div className="bg-secondary animate-pulse h-3 w-full rounded" />
            <div className="bg-secondary animate-pulse h-3 w-3/5 rounded" />
          </div>
        </div>
      ))}
    </div>
  );
}
