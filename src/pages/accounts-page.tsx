import { useCallback, useEffect, useMemo, useReducer, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { HeartIcon, BookmarkIcon, PencilIcon, Trash2Icon, UsersRoundIcon } from "lucide-react";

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
import { ActivationGatePrompt, NeedsActivationMark } from "@/components/activation-gate";
import { FollowingSelectDialog } from "@/components/following-select-dialog";
import { CookiesTxtImportDialog } from "@/components/cookies-txt-import-dialog";
import { isActivationGateCode } from "@/lib/journey-copy";
import {
  deleteAccount,
  importCookiesTxt,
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
import { createAccountTask, createFollowingTasks, listFollowingPage } from "@/lib/acquisition";
import {
  accountsReducer,
  auditTimestamp,
  draftChanged,
  initialAccountsState,
  statusTone,
  validateLabelDraft,
  type LabelEditState,
  type LoginOutcomeNotice,
} from "@/lib/accounts-state";
import { followingReducer, initialFollowingState, selectedAuthors } from "@/lib/following-state";
import type { SessionStatus } from "@/lib/accounts";
import { platformKey } from "@/lib/library";

// The accounts page (T 1.9 / FR-AC-01 entry; T 3.1 / FR-AC-04 cards;
// T 3.2 / FR-AC-01 J4 complete + FR-AC-02 paste; T 3.5 / FR-DL-07 the
// J7 following entry; T U.2 / FR-AC-01+02 the login redesign): the
// single primary CTA — the WebView login entry (J4 steps 1-2, the
// platform-native login as the only main entrance) with its waiting
// guidance card and the one-shot unfinished notice after an aborted
// flow (timeout / user-close distinguished) — the paste-Cookie backup
// method demoted under the header with its three-part guidance (when /
// how / security) inside the dialog, the cookies.txt import entry beside it (T 4.8 /
// FR-AC-03, the J4 variant), the multi-account card list —
// platform badge, label (inline-editable, H1), status, audit times —
// the delete flow with its IA-05 confirmation and the affected-task
// list (A2), and the account entries: the J3 my-archive buttons and
// the J7 following-list entry (the following-selection dialog's own
// state machine in `following-state`). The card flows are the pure
// state machines; this page is thin wiring (IPC in, events out).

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

/**
 * The page-level error text for one raw stable code (T 4.6 / FR-SH-09):
 * the activation gate's refusals render their own prompt — with the
 * go-activate action where that path is open — the login expiry renders
 * the re-login prompt, and everything else renders the page's own copy.
 */
function AccountPageError({ code }: { code: string }) {
  const { t } = useTranslation();
  if (isActivationGateCode(code)) return <ActivationGatePrompt code={code} />;
  if (code === "login_expired") return t("accounts.my.login_required");
  if (code === "account_unavailable") return t("accounts.errors.unavailable");
  if (code === "window_open_failed") return t("accounts.errors.window_failed");
  return t(accountErrorKey(code));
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
const STATUS_KEYS: Record<
  SessionStatus,
  | "accounts.status.logging_in"
  | "accounts.status.active"
  | "accounts.status.expired"
  | "accounts.status.aborted"
> = {
  logging_in: "accounts.status.logging_in",
  active: "accounts.status.active",
  expired: "accounts.status.expired",
  aborted: "accounts.status.aborted",
};

export function AccountsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [state, dispatch] = useReducer(accountsReducer, undefined, initialAccountsState);
  // The J7 following-selection dialog's own state machine (T 3.5) —
  // pure reducer beside the card list's, the same pattern.
  const [followingState, followingDispatch] = useReducer(
    followingReducer,
    undefined,
    initialFollowingState,
  );
  // Page-level failures (list/preview/add) — the card flows keep
  // their refusals inline in the reducer's edit/delete states.
  // The page error as the raw stable code — rendered through
  // `AccountPageError` (the gate codes carry their own prompt with the
  // go-activate action, T 4.6 / FR-SH-09).
  const [pageError, setPageError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    listAccounts()
      .then((accounts) => dispatch({ type: "accounts_loaded", accounts }))
      .catch((error: AccountCommandError) => setPageError(error.code));
  }, [t]);

  useEffect(() => {
    refresh();
    // Login state transitions are events (J4): the flow reports both
    // landings (active) and abandonments (aborted, no ghost account);
    // either way the placeholder card goes and the list refreshes. An
    // aborted flow's outcome grain (timeout / user_close, T U.2
    // point 3) rides the same event — the page's unfinished notice
    // keys on it.
    const promise = onAccountStateChanged((event) => {
      dispatch({ type: "login_flow_ended", status: event.status, outcome: event.outcome });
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
      setPageError("window_open_failed");
    });
  }, [t]);

  // -- the FR-AC-06-A2 re-login entry (the expired card's recovery) ---

  const handleRelogin = useCallback(
    (account: AccountRecord) => {
      setPageError(null);
      dispatch({ type: "relogin_started", account_id: account.account_id });
      reloginAccount(account.account_id).catch((error: AccountCommandError) => {
        dispatch({ type: "relogin_window_failed" });
        setPageError(error.code);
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

  // -- the cookies.txt import dialog (FR-AC-03, the J4 variant) -------

  const importCookiesTxtFile = useCallback(
    async (file: File) => {
      if (state.cookiesTxt?.busy) return;
      dispatch({ type: "cookies_txt_file_picked", fileName: file.name });
      try {
        // The webview reads the chosen file's text once and hands it to
        // the import command (parse, validate, land); the text is never
        // kept in state and never logged.
        const text = await file.text();
        const result = await importCookiesTxt(text);
        dispatch({
          type: "cookies_txt_submit_succeeded",
          account: result.account,
          imported: result.imported,
          otherDomain: result.other_domain,
          badLines: result.bad_lines,
        });
      } catch (error) {
        // A rejection without a command code is a read failure (the
        // file could not be read); a command refusal carries its code.
        const failure = error as { code?: unknown; lines?: unknown };
        const code =
          typeof failure?.code === "string" ? failure.code : "account_cookies_txt_read_failed";
        dispatch({
          type: "cookies_txt_submit_failed",
          code,
          lines: Array.isArray(failure?.lines)
            ? failure.lines.filter((line): line is number => typeof line === "number")
            : [],
        });
      }
    },
    [state.cookiesTxt],
  );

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
          // J3-E + T 4.6 (FR-SH-09): the login refusal renders the
          // re-login prompt; the activation gate's refusal renders its
          // own prompt (with the go-activate action where that path is
          // open); the supply's infra fault (account_unavailable) renders
          // the service copy instead — three different recoveries.
          setPageError(error.code);
          refresh();
        });
    },
    [t, navigate, refresh],
  );

  // -- the J7 entry (T 3.5 / FR-DL-07): the following selection ------

  // J7 steps 1-2: opening the dialog starts the first pull — the
  // account's session rides it (the same provide_session chain the J3
  // entries use; the click only enables on an active card, the gate
  // re-runs inside every page pull). A pull failure lands the
  // reducer's own faces: login_expired → the J7-E banner (the loaded
  // pages stay), anything else the inline retryable copy.
  const pullFollowingPage = useCallback((accountId: string, cursor: string | null) => {
    listFollowingPage(accountId, cursor)
      .then((page) =>
        followingDispatch({
          type: "page_loaded",
          authors: page.authors,
          next_cursor: page.next_cursor,
        }),
      )
      .catch((error: AccountCommandError) =>
        followingDispatch({ type: "page_failed", code: error.code }),
      );
  }, []);

  const openFollowing = useCallback(
    (account: AccountRecord) => {
      setPageError(null);
      followingDispatch({
        type: "dialog_opened",
        account_id: account.account_id,
        account_label: account.label,
      });
      pullFollowingPage(account.account_id, null);
    },
    [pullFollowingPage],
  );

  const loadMoreFollowing = useCallback(() => {
    // The reducer's canLoadMore guard already gates the button; the
    // cursor is the walk's own state.
    followingDispatch({ type: "load_more_started" });
    const { accountId, cursor } = followingState;
    if (accountId !== null) {
      pullFollowingPage(accountId, cursor);
    }
  }, [followingState, pullFollowingPage]);

  // T U.11 — the error card's retry entry: a fresh page-1 walk over
  // the same account (the reducer's retry_started resets the loaded
  // face; the pull restarts from cursor null).
  const retryFollowing = useCallback(() => {
    const accountId = followingState.accountId;
    if (accountId === null) return;
    followingDispatch({ type: "retry_started" });
    pullFollowingPage(accountId, null);
  }, [followingState.accountId, pullFollowingPage]);

  // J7 step 4: the expansion — one author_posts task per checked
  // author. The tasks are public (no account binding); the login may
  // have died mid-pull (J7-E) and the creation still proceeds on the
  // checked set. Success → the light notice rides the task page (the
  // jump is immediate; the notice travels as router state), a refusal
  // lands inline above the bar.
  const createFollowing = useCallback(() => {
    followingDispatch({ type: "create_started" });
    const selections = selectedAuthors(followingState).map((author) => ({
      author_id: author.profile.author_id,
      display_name: author.profile.nickname.trim() || author.profile.author_id,
      posts_url: author.posts_url,
    }));
    createFollowingTasks(selections)
      .then((started) => {
        const count = started.length;
        followingDispatch({ type: "create_succeeded", count });
        // J7 step 4's tail: light notice "Created N tasks" + jump to the task page —
        // the notice rides the router state (the tasks page renders it
        // once, then clears it).
        navigate("/tasks", { state: { followingCreated: count }, replace: false });
      })
      .catch((error: AccountCommandError) =>
        followingDispatch({ type: "create_failed", code: error.code }),
      );
  }, [followingState, navigate]);

  // J7-E's recovery: the banner's re-login entry reuses the card's own
  // lane (the window flow's end events refresh the account list; the
  // banner stays until a later pull succeeds).
  const reloginFollowing = useCallback(() => {
    const accountId = followingState.accountId;
    if (accountId === null) return;
    reloginAccount(accountId).catch(() => {
      // The window failed to open — the account page's own copy is the
      // recovery note; the banner stays.
      setPageError("window_open_failed");
    });
  }, [followingState.accountId, t]);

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
          setPageError(error.code);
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
        <h1 className="text-xl font-semibold tracking-tight">{t("pages.accounts.title")}</h1>
        <div className="flex items-center gap-2">
          {/* J4 step 1: the WebView entry — the page's single primary
              CTA (T U.2 point 1: the platform-native login is the only
              main entrance; the platform pick is implicit while douyin
              is the only adapter). */}
          <AppButton onClick={handleAdd} data-login-entry>
            {t("accounts.add_douyin")}
          </AppButton>
        </div>
      </div>
      <p className="text-muted-foreground text-sm">{t("accounts.multi_note")}</p>

      {pageError ? (
        <p className="text-destructive text-sm" role="alert" data-account-page-error={pageError}>
          <AccountPageError code={pageError} />
        </p>
      ) : null}

      {/* T U.2 point 1: the paste-Cookie entry, demoted to the
          secondary "backup method" — one muted line under the header
          (never a peer of the primary CTA). The guidance copy (when to
          use / how to get a Cookie / the security note) lives in the
          paste dialog itself, where the user is about to act. */}
      <p className="text-muted-foreground text-xs">
        {t("accounts.backup_entry.note")}{" "}
        <button
          type="button"
          className="underline underline-offset-2 hover:text-foreground"
          onClick={() => dispatch({ type: "paste_dialog_opened" })}
          data-paste-entry
        >
          {t("accounts.backup_entry.link")}
        </button>
      </p>

      {/* T 4.8 / FR-AC-03: the cookies.txt import entry — a second
          backup-method link under the header (the J4 variant); the
          guidance and the failure reasons live in its dialog. */}
      <p className="text-muted-foreground text-xs">
        {t("accounts.cookies_txt.entry_note")}{" "}
        <button
          type="button"
          className="underline underline-offset-2 hover:text-foreground"
          onClick={() => dispatch({ type: "cookies_txt_dialog_opened" })}
          data-cookies-txt-entry
        >
          {t("accounts.cookies_txt.entry_link")}
        </button>
      </p>

      {/* T U.2 point 3 / T U.9 point 2: the last flow's one-shot
          unfinished notice — an inline feedback card (with the retry
          entry), never a modal. The outcome grain picks the reason
          line; the unreachable grain renders the error face with the
          backup-method entry (open the paste-Cookie dialog). */}
      {state.loginNotice ? (
        <LoginNoticeCard
          notice={state.loginNotice}
          onRetry={handleAdd}
          onDismiss={() => dispatch({ type: "login_notice_dismissed" })}
          onUseBackup={() => dispatch({ type: "paste_dialog_opened" })}
        />
      ) : null}

      {/* J4 step 2's UI state: the window is up — the guidance card
          (T U.2 point 2) converts into a real card on landing. */}
      {state.loginInFlight ? <LoginGuidanceCard onReopen={handleAdd} /> : null}

      {state.pasteNotice ? (
        <p className="text-muted-foreground text-sm" data-paste-notice={state.pasteNotice}>
          {t("accounts.paste.notice.skipped", { count: state.pasteNotice })}
        </p>
      ) : null}

      {state.cookiesTxtNotice ? (
        <p className="text-muted-foreground text-sm" role="status" data-cookies-txt-notice="true">
          {t("accounts.cookies_txt.notice.landed", {
            imported: state.cookiesTxtNotice.imported,
            other: state.cookiesTxtNotice.otherDomain,
          })}
          {state.cookiesTxtNotice.badLines.length > 0
            ? ` ${t("accounts.cookies_txt.notice.bad_lines", {
                lines: state.cookiesTxtNotice.badLines.join(", "),
              })}`
            : null}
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
              editing={state.editing?.account_id === account.account_id ? state.editing : null}
              onDraftChange={(value) => dispatch({ type: "label_draft_changed", value })}
              onCommit={commitEdit}
              onCancel={() => dispatch({ type: "label_edit_canceled" })}
              onStartEdit={() => startEdit(account)}
              onRequestDelete={() => requestDelete(account)}
              onRequestRelogin={() => handleRelogin(account)}
              onArchiveMy={(kind) => startMyArchive(account, kind)}
              onOpenFollowing={() => openFollowing(account)}
            />
          ))}
        </div>
      )}

      {/* FR-AC-02: the paste-Cookie dialog — the demoted backup
          method's own surface (T U.2 point 1), carrying the three-part
          guidance: when to use it, how to get a Cookie (three short
          steps), and the security note. The dialog opens from the
          backup-method link under the header, never a peer CTA. */}
      <AppDialog
        open={state.pasting !== null}
        onOpenChange={(open) => (!open ? dispatch({ type: "paste_dialog_closed" }) : undefined)}
      >
        <AppDialogContent>
          <AppDialogHeader>
            <AppDialogTitle>{t("accounts.paste.title")}</AppDialogTitle>
            <AppDialogDescription>{t("accounts.paste.description")}</AppDialogDescription>
          </AppDialogHeader>
          {/* T U.2 point 1: the backup method's guidance — the three
              essentials a non-technical user needs before pasting:
              when this applies, how to get the string (three steps),
              and the security note. */}
          <div
            className="bg-secondary/40 flex flex-col gap-1.5 rounded-lg border p-3 text-xs"
            data-paste-guidance
          >
            <p className="text-sm font-medium">{t("accounts.paste.guidance.title")}</p>
            <p className="text-muted-foreground">{t("accounts.paste.guidance.when")}</p>
            <p className="text-muted-foreground">{t("accounts.paste.guidance.how")}</p>
            <p className="text-muted-foreground">{t("accounts.paste.guidance.security")}</p>
          </div>
          <AppTextarea
            value={state.pasting?.draft ?? ""}
            onChange={(event) =>
              dispatch({ type: "paste_draft_changed", value: event.target.value })
            }
            rows={6}
            placeholder={t("accounts.paste.placeholder")}
            aria-label={t("accounts.paste.aria")}
            disabled={state.pasting?.busy ?? false}
            invalid={state.pasting?.error != null}
            data-paste-input
          />
          {state.pasting?.error ? (
            <p
              className="text-destructive text-sm"
              role="alert"
              data-paste-error={state.pasting.error}
            >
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

      {/* FR-AC-03: the cookies.txt import dialog — the J4 variant's
          surface; choosing a file starts the import. */}
      {state.cookiesTxt ? (
        <CookiesTxtImportDialog
          state={state.cookiesTxt}
          onFile={(file) => void importCookiesTxtFile(file)}
          onClose={() => dispatch({ type: "cookies_txt_dialog_closed" })}
        />
      ) : null}

      {/* T 3.5 / FR-DL-07: the J7 following-selection dialog — the card
          entry's surface: the pure state machine renders, and this
          page owns the IPC. */}
      <FollowingSelectDialog
        state={followingState}
        onToggle={(authorId) => followingDispatch({ type: "author_toggled", author_id: authorId })}
        onSearch={(value) => followingDispatch({ type: "search_changed", value })}
        onLoadMore={loadMoreFollowing}
        onRetry={retryFollowing}
        onCreate={createFollowing}
        onRelogin={reloginFollowing}
        onClose={() => followingDispatch({ type: "dialog_closed" })}
      />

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
                    {task.display_name ??
                      t("accounts.delete.affected_fallback", { id: task.task_id })}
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

/** T U.2 point 2: the J4 waiting state's guidance card — the
 * platform-native login's companion while the WebView window is up.
 * The copy answers the user's three questions at once: what happened
 * (the window opened), what to do (scan / phone login inside it), and
 * what happens next (auto-return on completion) — plus the timeout
 * pre-announcement (finish within 10 minutes) and the reopen entry for
 * a window lost behind others or closed by accident (the click reopens
 * it; while it is still up, the same entry re-focuses it — the
 * spawn's existing-window semantics are exactly the recovery). */
export function LoginGuidanceCard({ onReopen }: { onReopen: () => void }) {
  const { t } = useTranslation();
  return (
    <div
      data-login-guidance
      className="bg-secondary/40 flex flex-col gap-2 rounded-lg border border-dashed p-4"
    >
      <p className="text-sm font-medium">{t("accounts.login_waiting.title")}</p>
      <p className="text-muted-foreground text-sm">{t("accounts.login_waiting.hint")}</p>
      <p className="text-muted-foreground text-xs">{t("accounts.login_waiting.deadline")}</p>
      <div>
        <AppButton size="sm" variant="secondary" onClick={onReopen} data-login-guidance-reopen>
          {t("accounts.login_waiting.reopen")}
        </AppButton>
      </div>
    </div>
  );
}

/** T U.2 point 3: the one-shot unfinished notice after an aborted
 * flow — the light feedback: the incomplete title, the reason line
 * keyed on the outcome grain, and the retry entry. Rendered once
 * after the window closed (timeout or user-close); a new attempt or
 * the notice's own dismissal clears it. Never a modal — a quiet
 * inline card.
 *
 * T U.9 point 2: the `unreachable` grain renders the notice's error
 * face — the same card shape with the error title/reason copy and
 * TWO recovery entries: the retry (reopen the login window) and the
 * backup method (open the paste-Cookie dialog — the degraded lane the
 * unreachable state is exactly the use case for). The error face stays
 * this one component (not a separate card): the notice is already the
 * page's inline non-modal feedback surface, its lifecycle (one-shot,
 * dismissed, replaced by the next flow) is outcome-agnostic, and only
 * the copy + the second entry differ — a new component would fork the
 * lifecycle rules for no state-machine gain. */
export function LoginNoticeCard({
  notice,
  onRetry,
  onDismiss,
  onUseBackup,
}: {
  notice: LoginOutcomeNotice;
  onRetry: () => void;
  onDismiss: () => void;
  /** T U.9: the unreachable face's second entry — open the paste-Cookie
   * dialog (the backup lane's degraded recovery). */
  onUseBackup: () => void;
}) {
  const { t } = useTranslation();
  const reasonKey =
    notice === "timeout"
      ? "accounts.login_notice.reason_timeout"
      : notice === "user_close"
        ? "accounts.login_notice.reason_user_close"
        : "accounts.login_notice.reason_unreachable";
  const titleKey =
    notice === "unreachable"
      ? "accounts.login_notice.unreachable_title"
      : "accounts.login_notice.title";
  return (
    <div
      data-login-notice={notice}
      role="status"
      className="bg-secondary/40 flex flex-col gap-1.5 rounded-lg border p-4"
    >
      <div className="flex items-center justify-between gap-3">
        <p className="text-sm font-medium">{t(titleKey)}</p>
        <button
          type="button"
          className="text-muted-foreground hover:text-foreground rounded p-1"
          aria-label={t("accounts.login_notice.dismiss_aria")}
          onClick={onDismiss}
          data-login-notice-dismiss
        >
          {t("actions.close")}
        </button>
      </div>
      <p className="text-muted-foreground text-sm">{t(reasonKey)}</p>
      <div className="flex items-center gap-2">
        <AppButton size="sm" onClick={onRetry} data-login-notice-retry>
          {t("accounts.login_notice.retry")}
        </AppButton>
        {notice === "unreachable" ? (
          <AppButton size="sm" variant="secondary" onClick={onUseBackup} data-login-notice-backup>
            {t("accounts.login_notice.use_backup")}
          </AppButton>
        ) : null}
      </div>
    </div>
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
          <AppBadge tone="muted">{platformLabelKey ? t(platformLabelKey) : "douyin"}</AppBadge>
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
 * entries land a *new* row instead; T 3.2's recorded behavior).
 * Exported for the T U.7 component tests (the U2 sub-component
 * precedent: LoginGuidanceCard / LoginNoticeCard) — the card's own
 * entry structure (the quiet delete icon vs the solid re-login)
 * renders deterministically without driving the page's IPC seam. */
export function AccountCard({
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
  onOpenFollowing,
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
  /** The J7 entry (T 3.5): open the following selection. */
  onOpenFollowing: () => void;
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
      data-account-platform={account.platform}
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
          {/* T U.7 (UX-R1-14): the delete entry demoted from a resident
              danger-solid button to a quiet icon entry (the label-edit
              pencil pattern); the recovery entry above stays the heavier
              visual weight (hook + IA-05 chain unchanged; the aria-label
              keeps the entry reachable for screen readers). */}
          <button
            type="button"
            onClick={onRequestDelete}
            aria-label={t("accounts.delete.aria")}
            title={t("accounts.delete.aria")}
            className="text-muted-foreground hover:text-foreground shrink-0 rounded p-1"
            data-account-delete={account.account_id}
          >
            <Trash2Icon className="size-3.5" aria-hidden />
          </button>
        </div>
      </div>
      {/* — the J3 entries (T 3.4 / FR-DL-05/06): archive-my buttons —
              active card: enabled (the hard rule runs inside the
              creation command); other states: disabled + the J3-E
              hint (the card's re-login entry is the recovery). The
              marker (T 4.6 / FR-SH-09, A5): these entries create
              listing work — it shows while the gate is closed. */}
      <div className="flex flex-wrap items-center gap-2">
        <NeedsActivationMark dataAttr="account-entries" />
        <AppButton
          size="sm"
          variant="secondary"
          disabled={account.status !== "active"}
          title={account.status === "active" ? undefined : t("accounts.my.login_required")}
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
          title={account.status === "active" ? undefined : t("accounts.my.login_required")}
          data-account-my-collections={account.account_id}
          onClick={() => onArchiveMy("my_collections")}
        >
          <BookmarkIcon className="size-3.5" aria-hidden />
          {t("accounts.my.collections")}
        </AppButton>
        {/* — the J7 entry (T 3.5 / FR-DL-07): the following selection —
                active card: enabled (the session gate re-runs inside
                every page pull); other states: disabled with the same
                login hint. — */}
        <AppButton
          size="sm"
          variant="secondary"
          disabled={account.status !== "active"}
          title={account.status === "active" ? undefined : t("accounts.my.login_required")}
          data-account-following={account.account_id}
          onClick={onOpenFollowing}
        >
          <UsersRoundIcon className="size-3.5" aria-hidden />
          {t("accounts.following.entry")}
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
