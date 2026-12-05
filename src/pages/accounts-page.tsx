import { useCallback, useEffect, useMemo, useReducer, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { HeartIcon, BookmarkIcon, PencilIcon, Trash2Icon } from "lucide-react";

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
import { AppTextarea } from "@/components/app/app-textarea";
import {
  deleteAccount,
  listAccounts,
  onAccountStateChanged,
  onSessionExpired,
  openLoginWindow,
  pasteCookie,
  previewDeleteAccount,
  reloginAccount,
  renameAccountLabel,
  type AccountCommandError,
  type AccountRecord,
} from "@/lib/accounts";
import { createAccountTask } from "@/lib/acquisition";
import {
  accountsReducer,
  auditTimestamp,
  draftChanged,
  initialAccountsState,
  statusTone,
  validateLabelDraft,
  type LabelEditState,
} from "@/lib/accounts-state";
import type { SessionStatus } from "@/lib/accounts";
import { platformKey } from "@/lib/library";

// The accounts page (T 1.9 / FR-AC-01 entry; T 3.1 / FR-AC-04 cards;
// T 3.2 / FR-AC-01 J4 complete + FR-AC-02 paste): the two login
// entries (the WebView window — J4 steps 1-2 with its signing-in
// placeholder card — and the paste-Cookie dialog — the J4 paste variant), the
// multi-account card list — platform badge, label (inline-editable,
// H1), status, audit times — and the delete flow with its IA-05
// confirmation and the affected-task list (A2). The card flows are the
// pure state machine in `accounts-state`; this page is thin wiring
// (IPC in, events out).

/** The page's inline-error i18n keys, by command failure code. */
type AccountErrorKey =
  | "accounts.errors.label_invalid"
  | "accounts.errors.not_found"
  | "accounts.errors.unavailable"
  | "accounts.errors.delete_failed"
  | "accounts.errors.window_failed"
  | "accounts.errors.relogin_invalid";

/** Maps a command failure code onto the page's inline-error key. */
function accountErrorKey(code: string): AccountErrorKey {
  switch (code) {
    case "account_label_invalid":
      return "accounts.errors.label_invalid";
    case "account_not_found":
      return "accounts.errors.not_found";
    case "account_unavailable":
      return "accounts.errors.unavailable";
    case "account_delete_failed":
    case "account_task_failed":
      return "accounts.errors.delete_failed";
    case "account_relogin_invalid":
      return "accounts.errors.relogin_invalid";
    default:
      return "accounts.errors.window_failed";
  }
}

/** The paste dialog's inline-error i18n keys — every refusal reason
 * its own copy (FR-AC-02: a specific failure reason). */
type PasteErrorKey =
  | "accounts.paste.errors.empty"
  | "accounts.paste.errors.unparseable"
  | "accounts.paste.errors.missing_keys"
  | "accounts.paste.errors.invalid"
  | "accounts.paste.errors.unverifiable"
  | "accounts.paste.errors.task_failed";

/** Maps a paste refusal code onto the dialog's inline-error key. */
function pasteErrorKey(code: string): PasteErrorKey {
  switch (code) {
    case "account_paste_empty":
      return "accounts.paste.errors.empty";
    case "account_paste_unparseable":
      return "accounts.paste.errors.unparseable";
    case "account_paste_missing_keys":
      return "accounts.paste.errors.missing_keys";
    case "account_paste_invalid":
      return "accounts.paste.errors.invalid";
    case "account_paste_unverifiable":
      return "accounts.paste.errors.unverifiable";
    default:
      // Landing failures (store/crypto) — the generic retry copy.
      return "accounts.paste.errors.task_failed";
  }
}

/** The status chip's locale keys, by session status. */
const STATUS_KEYS: Record<SessionStatus, "accounts.status.logging_in" | "accounts.status.active" | "accounts.status.expired" | "accounts.status.aborted"> = {
  logging_in: "accounts.status.logging_in",
  active: "accounts.status.active",
  expired: "accounts.status.expired",
  aborted: "accounts.status.aborted",
};

export function AccountsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [state, dispatch] = useReducer(accountsReducer, undefined, initialAccountsState);
  // Page-level failures (list/preview/add) — the card flows keep
  // their refusals inline in the reducer's edit/delete states.
  const [pageError, setPageError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    listAccounts()
      .then((accounts) => dispatch({ type: "accounts_loaded", accounts }))
      .catch((error: AccountCommandError) => setPageError(t(accountErrorKey(error.code))));
  }, [t]);

  useEffect(() => {
    refresh();
    // Login state transitions are events (J4): the flow reports both
    // landings (active) and abandonments (aborted, no ghost account);
    // either way the placeholder card goes and the list refreshes.
    const promise = onAccountStateChanged((event) => {
      dispatch({ type: "login_flow_ended", status: event.status });
      refresh();
    });
    // The maintenance lane's invalidation announcements (T 3.3 /
    // ACC-02): the expired badge flips in place on the event and the
    // refresh re-queries the audit facts — a reminder, never a modal.
    const expired = onSessionExpired((event) => {
      dispatch({
        type: "session_expired",
        account_id: event.account_id,
        platform: event.platform,
      });
      refresh();
    });
    return () => {
      void promise.then((unlisten) => unlisten());
      void expired.then((unlisten) => unlisten());
    };
  }, [refresh]);

  // -- the J4 WebView entry (steps 1-2) --------------------------------

  const handleAdd = useCallback(() => {
    setPageError(null);
    dispatch({ type: "login_window_opened" });
    openLoginWindow().catch(() => {
      dispatch({ type: "login_window_open_failed" });
      setPageError(t("accounts.errors.window_failed"));
    });
  }, [t]);

  // -- the FR-AC-06-A2 re-login entry (the expired card's recovery) ---

  const handleRelogin = useCallback(
    (account: AccountRecord) => {
      setPageError(null);
      dispatch({ type: "relogin_started", account_id: account.account_id });
      reloginAccount(account.account_id).catch((error: AccountCommandError) => {
        dispatch({ type: "relogin_window_failed" });
        setPageError(t(accountErrorKey(error.code)));
      });
    },
    [t],
  );

  // -- the paste dialog (FR-AC-02, the J4 variant) ---------------------

  const submitPaste = useCallback(async () => {
    const pasting = state.pasting;
    if (!pasting || pasting.busy) return;
    dispatch({ type: "paste_submit_started" });
    try {
      const result = await pasteCookie(pasting.draft);
      dispatch({
        type: "paste_submit_succeeded",
        account: result.account,
        skipped_lines: result.skipped_lines,
      });
    } catch (error) {
      dispatch({ type: "paste_submit_failed", code: (error as AccountCommandError).code });
    }
  }, [state.pasting]);

  // -- the J3 entry (T 3.4 / FR-DL-05/06): archive-my-likes/favorites --

  // J3 steps 1-2: the card's entry takes the account's session; the
  // hard rule runs inside the creation command (active → create +
  // jump to the task center, IA-01; a refused gate answers
  // login_expired → the J3-E copy, the re-login entry is the card's
  // own). The click only enables on an active card, so the refusal
  // path is the expired-between-render-and-click race.
  const startMyArchive = useCallback(
    (account: AccountRecord, kind: "my_likes" | "my_collections") => {
      setPageError(null);
      const nameKey =
        kind === "my_likes" ? "accounts.my.name_likes" : "accounts.my.name_collections";
      createAccountTask(account.account_id, kind, `${t(nameKey)} · ${account.label}`)
        .then(() => navigate("/tasks"))
        .catch((error: AccountCommandError) => {
          // J3-E: the login refusal renders the re-login prompt; the
          // supply's infra fault (account_unavailable) renders the
          // service copy instead — two different recoveries.
          const key =
            error.code === "login_expired"
              ? "accounts.my.login_required"
              : "accounts.errors.unavailable";
          setPageError(t(key));
          refresh();
        });
    },
    [t, navigate, refresh],
  );

  // -- the label inline edit (H1) --------------------------------------

  const startEdit = useCallback((account: AccountRecord) => {
    dispatch({ type: "label_edit_started", account_id: account.account_id, label: account.label });
  }, []);

  const commitEdit = useCallback(async () => {
    const editing = state.editing;
    if (!editing || editing.saving) return;
    dispatch({ type: "label_save_started" });
    try {
      const account = await renameAccountLabel(editing.account_id, editing.draft);
      dispatch({ type: "label_save_succeeded", account });
    } catch (error) {
      dispatch({ type: "label_save_failed", code: (error as AccountCommandError).code });
    }
  }, [state.editing]);

  // -- the delete flow (IA-05 / A2) ------------------------------------

  const requestDelete = useCallback(
    (account: AccountRecord) => {
      setPageError(null);
      previewDeleteAccount(account.account_id)
        .then((preview) => dispatch({ type: "delete_preview_loaded", preview }))
        .catch((error: AccountCommandError) => {
          setPageError(t(accountErrorKey(error.code)));
        });
    },
    [t],
  );

  const confirmDelete = useCallback(async () => {
    const deleting = state.deleting;
    if (!deleting || deleting.busy) return;
    dispatch({ type: "delete_confirm_started" });
    try {
      await deleteAccount(deleting.preview.account.account_id);
      dispatch({
        type: "delete_succeeded",
        account_id: deleting.preview.account.account_id,
      });
    } catch (error) {
      dispatch({ type: "delete_failed", code: (error as AccountCommandError).code });
    }
  }, [state.deleting]);

  // The delete dialog's affected-task names, rendered inline.
  const affectedTasks = useMemo(() => state.deleting?.preview.bound_tasks ?? [], [state.deleting]);

  return (
    <section className="flex flex-1 flex-col gap-4 p-6">
      <div className="flex items-center justify-between gap-3">
        <h1 className="text-lg font-medium">{t("pages.accounts.title")}</h1>
        <div className="flex items-center gap-2">
          {/* J4 paste variant (FR-AC-02): the paste-Cookie entry. */}
          <AppButton variant="secondary" onClick={() => dispatch({ type: "paste_dialog_opened" })}>
            {t("accounts.add_paste")}
          </AppButton>
          {/* J4 step 1: the WebView entry (the platform pick is implicit while
              douyin is the only adapter). */}
          <AppButton onClick={handleAdd}>{t("accounts.add_douyin")}</AppButton>
        </div>
      </div>
      <p className="text-muted-foreground text-sm">{t("accounts.multi_note")}</p>

      {pageError ? (
        <p className="text-destructive text-sm" role="alert">
          {pageError}
        </p>
      ) : null}

      {/* J4 step 2's UI state: the window is up — the placeholder card
          (signing-in) converts into a real card on landing. */}
      {state.loginInFlight ? (
        <p className="text-muted-foreground text-sm">{t("accounts.window_open")}</p>
      ) : null}

      {state.pasteNotice ? (
        <p className="text-muted-foreground text-sm" data-paste-notice={state.pasteNotice}>
          {t("accounts.paste.notice.skipped", { count: state.pasteNotice })}
        </p>
      ) : null}

      {state.loginInFlight ? (
        <LoginPlaceholderCard />
      ) : state.accounts.length === 0 ? (
        <div className="bg-secondary/40 flex flex-col items-start gap-1.5 rounded-lg border border-dashed p-6">
          <p className="text-sm font-medium">{t("accounts.empty.title")}</p>
          <p className="text-muted-foreground text-sm">{t("accounts.empty.guidance")}</p>
        </div>
      ) : (
        <div className="flex flex-col gap-2" data-accounts-list>
          {state.accounts.map((account) => (
            <AccountCard
              key={account.account_id}
              account={account}
              reloginBusy={state.reloginInFlight === account.account_id}
              editing={
                state.editing?.account_id === account.account_id ? state.editing : null
              }
              onDraftChange={(value) => dispatch({ type: "label_draft_changed", value })}
              onCommit={commitEdit}
              onCancel={() => dispatch({ type: "label_edit_canceled" })}
              onStartEdit={() => startEdit(account)}
              onRequestDelete={() => requestDelete(account)}
              onRequestRelogin={() => handleRelogin(account)}
              onArchiveMy={(kind) => startMyArchive(account, kind)}
            />
          ))}
        </div>
      )}

      {/* FR-AC-02: the paste-Cookie dialog. */}
      <AppDialog
        open={state.pasting !== null}
        onOpenChange={(open) => (!open ? dispatch({ type: "paste_dialog_closed" }) : undefined)}
      >
        <AppDialogContent>
          <AppDialogHeader>
            <AppDialogTitle>{t("accounts.paste.title")}</AppDialogTitle>
            <AppDialogDescription>{t("accounts.paste.description")}</AppDialogDescription>
          </AppDialogHeader>
          <AppTextarea
            value={state.pasting?.draft ?? ""}
            onChange={(event) => dispatch({ type: "paste_draft_changed", value: event.target.value })}
            rows={6}
            placeholder={t("accounts.paste.placeholder")}
            aria-label={t("accounts.paste.aria")}
            disabled={state.pasting?.busy ?? false}
            invalid={state.pasting?.error != null}
            data-paste-input
          />
          {state.pasting?.error ? (
            <p className="text-destructive text-sm" role="alert" data-paste-error={state.pasting.error}>
              {t(pasteErrorKey(state.pasting.error))}
            </p>
          ) : null}
          <AppDialogFooter>
            <AppButton
              variant="secondary"
              onClick={() => dispatch({ type: "paste_dialog_closed" })}
              disabled={state.pasting?.busy ?? false}
            >
              {t("actions.cancel")}
            </AppButton>
            <AppButton
              onClick={submitPaste}
              disabled={state.pasting?.busy || !(state.pasting?.draft.trim() ?? "")}
              data-paste-submit
            >
              {t("accounts.paste.submit")}
            </AppButton>
          </AppDialogFooter>
        </AppDialogContent>
      </AppDialog>

      {/* IA-05: the delete confirmation, with A2's affected-task list. */}
      <AppDialog
        open={state.deleting !== null}
        onOpenChange={(open) => (!open ? dispatch({ type: "delete_dialog_closed" }) : undefined)}
      >
        <AppDialogContent>
          <AppDialogHeader>
            <AppDialogTitle>{t("accounts.delete.title")}</AppDialogTitle>
            <AppDialogDescription>
              {t("accounts.delete.description", {
                label: state.deleting?.preview.account.label ?? "",
              })}
            </AppDialogDescription>
          </AppDialogHeader>
          {affectedTasks.length > 0 ? (
            <div className="flex flex-col gap-1">
              <p className="text-sm font-medium">
                {t("accounts.delete.affected_title", { count: affectedTasks.length })}
              </p>
              <ul className="text-muted-foreground flex flex-col gap-0.5 text-sm">
                {affectedTasks.map((task) => (
                  <li key={task.task_id}>
                    {task.display_name ?? t("accounts.delete.affected_fallback", { id: task.task_id })}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
          {state.deleting?.error ? (
            <p className="text-destructive text-sm" role="alert">
              {t(accountErrorKey(state.deleting.error))}
            </p>
          ) : null}
          <AppDialogFooter>
            <AppButton
              variant="secondary"
              onClick={() => dispatch({ type: "delete_dialog_closed" })}
              disabled={state.deleting?.busy ?? false}
            >
              {t("actions.cancel")}
            </AppButton>
            <AppButton
              variant="danger"
              onClick={confirmDelete}
              disabled={state.deleting?.busy ?? false}
            >
              {t("accounts.delete.confirm")}
            </AppButton>
          </AppDialogFooter>
        </AppDialogContent>
      </AppDialog>
    </section>
  );
}

/** The J4 step-2 placeholder card: the in-flight login. The
 * landing replaces it with a real card (the event refresh); an
 * abandonment removes it with no row behind (E: no ghost account). */
function LoginPlaceholderCard() {
  const { t } = useTranslation();
  const platformLabelKey = platformKey("douyin");
  return (
    <div
      data-account-placeholder
      className="bg-card text-card-foreground flex flex-col gap-2 rounded-lg border border-dashed p-3"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <AppBadge tone="muted">
            {platformLabelKey ? t(platformLabelKey) : "douyin"}
          </AppBadge>
          <p className="text-muted-foreground truncate text-sm font-medium">
            {t("accounts.placeholder.hint")}
          </p>
        </div>
        <AppBadge tone={statusTone("logging_in")} data-account-status="logging_in">
          {t(STATUS_KEYS.logging_in)}
        </AppBadge>
      </div>
    </div>
  );
}

/** One account card: platform badge, label (inline edit), status, audit.
 * An expired card carries the FR-AC-06-A2 re-login entry — the recovery
 * lane that transitions the existing row back to active (the add
 * entries land a *new* row instead; T 3.2's recorded behavior). */
function AccountCard({
  account,
  reloginBusy,
  editing,
  onDraftChange,
  onCommit,
  onCancel,
  onStartEdit,
  onRequestDelete,
  onRequestRelogin,
  onArchiveMy,
}: {
  account: AccountRecord;
  reloginBusy: boolean;
  editing: LabelEditState | null;
  onDraftChange: (value: string) => void;
  onCommit: () => void;
  onCancel: () => void;
  onStartEdit: () => void;
  onRequestDelete: () => void;
  onRequestRelogin: () => void;
  /** The J3 entry (T 3.4): which own-listing to archive. */
  onArchiveMy: (kind: "my_likes" | "my_collections") => void;
}) {
  const { t } = useTranslation();
  const platformLabelKey = platformKey(account.platform);

  const validated = auditTimestamp(account.last_validated_at);
  const used = auditTimestamp(account.last_used_at);
  const created = auditTimestamp(account.created_at);
  const draftValid = editing !== null && validateLabelDraft(editing.draft) !== null;
  const committable =
    editing !== null && draftValid && draftChanged(editing, account.label) && !editing.saving;

  return (
    <div
      data-account-card={account.account_id}
      className="bg-card text-card-foreground flex flex-col gap-2 rounded-lg border p-3"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <AppBadge tone="muted">
            {platformLabelKey ? t(platformLabelKey) : account.platform}
          </AppBadge>
          {editing ? (
            <div className="flex min-w-0 flex-1 items-center gap-2">
              <AppInput
                value={editing.draft}
                onChange={(event) => onDraftChange(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") onCommit();
                  if (event.key === "Escape") onCancel();
                }}
                autoFocus
                aria-label={t("accounts.label.aria")}
                invalid={!draftValid}
                data-account-label-input
                className="h-8 max-w-64"
              />
              <AppButton size="sm" onClick={onCommit} disabled={!committable}>
                {t("accounts.label.save")}
              </AppButton>
              <AppButton
                size="sm"
                variant="ghost"
                onClick={onCancel}
                disabled={editing.saving}
                data-account-label-cancel
              >
                {t("actions.cancel")}
              </AppButton>
            </div>
          ) : (
            <>
              <p className="truncate text-sm font-medium" data-account-label={account.label}>
                {account.label}
              </p>
              <button
                type="button"
                onClick={onStartEdit}
                aria-label={t("accounts.label.aria")}
                title={t("accounts.label.aria")}
                className="text-muted-foreground hover:text-foreground shrink-0 rounded p-1"
                data-account-label-edit
              >
                <PencilIcon className="size-3.5" aria-hidden />
              </button>
            </>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <AppBadge tone={statusTone(account.status)} data-account-status={account.status}>
            {t(STATUS_KEYS[account.status])}
          </AppBadge>
          {/* — the FR-AC-06-A2 recovery entry (the window reopens in
              recovery mode; its end events clear the busy face) — */}
          {account.status === "expired" ? (
            <AppButton
              size="sm"
              onClick={onRequestRelogin}
              disabled={reloginBusy}
              data-account-relogin={account.account_id}
            >
              {t("accounts.relogin")}
            </AppButton>
          ) : null}
          <AppButton
            variant="danger"
            size="sm"
            onClick={onRequestDelete}
            data-account-delete={account.account_id}
          >
            <Trash2Icon className="size-3.5" aria-hidden />
            {t("accounts.delete.confirm")}
          </AppButton>
        </div>
      </div>
      {/* — the J3 entries (T 3.4 / FR-DL-05/06): archive-my buttons —
              active card: enabled (the hard rule runs inside the
              creation command); other states: disabled + the J3-E
              hint (the card's re-login entry is the recovery). — */}
      <div className="flex flex-wrap items-center gap-2">
        <AppButton
          size="sm"
          variant="secondary"
          disabled={account.status !== "active"}
          title={
            account.status === "active"
              ? undefined
              : t("accounts.my.login_required")
          }
          data-account-my-likes={account.account_id}
          onClick={() => onArchiveMy("my_likes")}
        >
          <HeartIcon className="size-3.5" aria-hidden />
          {t("accounts.my.likes")}
        </AppButton>
        <AppButton
          size="sm"
          variant="secondary"
          disabled={account.status !== "active"}
          title={
            account.status === "active"
              ? undefined
              : t("accounts.my.login_required")
          }
          data-account-my-collections={account.account_id}
          onClick={() => onArchiveMy("my_collections")}
        >
          <BookmarkIcon className="size-3.5" aria-hidden />
          {t("accounts.my.collections")}
        </AppButton>
      </div>
      {account.status === "expired" ? (
        <p className="text-muted-foreground text-xs" data-account-expired-note>
          {t("accounts.relogin_note")}
        </p>
      ) : null}
      {editing?.error ? (
        <p className="text-destructive text-xs" role="alert">
          {t(accountErrorKey(editing.error))}
        </p>
      ) : editing && !draftValid ? (
        <p className="text-muted-foreground text-xs">{t("accounts.label.invalid")}</p>
      ) : (
        <p className="text-muted-foreground truncate text-xs">
          {t("accounts.audit.created", { time: created ?? "—" })}
          <span className="mx-1.5">·</span>
          {t("accounts.audit.validated", { time: validated ?? "—" })}
          <span className="mx-1.5">·</span>
          {t("accounts.audit.used", { time: used ?? "—" })}
        </p>
      )}
    </div>
  );
}
