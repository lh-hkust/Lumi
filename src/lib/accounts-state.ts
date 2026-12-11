/**
 * The accounts page's state machine (T 3.1 / FR-AC-04 — L3-testable
 * core; T 3.2 / FR-AC-01/02 — the J4 flows; T U.2 — the login
 * redesign's added faces): the card list, the J4 login placeholder (the
 * in-flight WebView login), the last flow's one-shot unfinished notice
 * (`loginNotice` — the aborted/timeout feedback with its retry entry),
 * the paste-Cookie dialog (FR-AC-02), the label inline-edit flow (H1),
 * and the delete-confirmation flow (IA-05 / A2).
 *
 * Extracted from the page on purpose (the phase's test strategy, the
 * `library-browse-state` pattern): the label rules, the J4 step-2 UI
 * states (the signing-in placeholder converting to a live card; an
 * abandonment leaving no ghost account — and now the page's own
 * incomplete-plus-retry feedback distinguishing timeout from
 * user-close), the cookies.txt import dialog (FR-AC-03), and the
 * edit/delete/paste transitions are pure
 * functions of events, so the scenario matrix runs headless in vitest
 * (`src/lib/accounts-state.test.ts`) while the page stays a thin
 * event-wiring shell (IPC in, events out). The reducer owns no I/O.
 *
 * The label rules mirror the Rust use case (`manage::validate_label`):
 * the draft trims, must be non-empty, and at most
 * {@link LABEL_MAX_CHARS} characters — validation is client-side
 * affordance; the command re-validates authoritatively.
 */

import { LABEL_MAX_CHARS, type AccountRecord, type DeletePreview } from "@/lib/accounts";

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** One account's inline label edit (H1). */
export interface LabelEditState {
  /** The account being edited. */
  account_id: string;
  /** The draft text (uncommitted). */
  draft: string;
  /** Whether the save is in flight (FB-03: repeat commits disabled). */
  saving: boolean;
  /** The refusal's stable code, inline under the field. */
  error: string | null;
}

/** The delete-confirmation dialog's local state (IA-05 / A2). */
export interface DeleteDialogState {
  /** The preview the dialog renders (account + affected tasks). */
  preview: DeletePreview;
  /** Whether the delete is in flight (FB-03). */
  busy: boolean;
  /** The refusal's stable code, inline in the dialog. */
  error: string | null;
}

/** The paste-Cookie dialog's local state (FR-AC-02). */
export interface PasteDialogState {
  /** The pasted draft (uncommitted). */
  draft: string;
  /** Whether the parse → validate → land run is in flight (FB-03). */
  busy: boolean;
  /** The refusal's stable code, inline in the dialog — one of the
   * `account_paste_*` family (each a distinct, specific reason). */
  error: string | null;
}

/** The cookies.txt import dialog's local state (FR-AC-03, the J4
 * variant). The chosen file's *name* is kept for the line under the
 * pick button; its content is read once and never held in state. */
export interface CookiesTxtDialogState {
  /** The chosen file's name; `null` until one is chosen. */
  fileName: string | null;
  /** Whether the read → parse → validate → land run is in flight (FB-03). */
  busy: boolean;
  /** The refusal's stable code — one of the `account_cookies_txt_*`
   * family (each a distinct, specific reason). */
  error: string | null;
  /** The 1-based line numbers a format refusal names (empty for every
   * other refusal) — FR-AC-03's specific reason. */
  errorLines: number[];
}

/** The landed import's note under the card list. */
export interface CookiesTxtNotice {
  /** Cookies stored for the platform domain. */
  imported: number;
  /** Cookies ignored because they belong to other domains. */
  otherDomain: number;
  /** 1-based line numbers that did not parse (skipped). */
  badLines: number[];
}

/** The accounts page's state. */
export interface AccountsState {
  /** Every account card, the list command's answer. */
  accounts: AccountRecord[];
  /** The open label edit, if any (one at a time). */
  editing: LabelEditState | null;
  /** The open delete dialog, if any. */
  deleting: DeleteDialogState | null;
  /** The J4 in-flight login: the placeholder card ("signing-in") shows
   * while the WebView login window is up (step 2's UI state). */
  loginInFlight: boolean;
  /** The open paste dialog, if any (the J4 paste variant). */
  pasting: PasteDialogState | null;
  /** How many pasted lines the last landing ignored (the muted note
   * under the list); `null` when the last paste had none. */
  pasteNotice: number | null;
  /** The open cookies.txt import dialog, if any (the J4 variant). */
  cookiesTxt: CookiesTxtDialogState | null;
  /** The last cookies.txt import's note under the list (FR-AC-03);
   * `null` until one lands. */
  cookiesTxtNotice: CookiesTxtNotice | null;
  /** The account whose FR-AC-06-A2 re-login window is up (the expired
   * card's re-login button's busy face — cleared by the flow's
   * `login_flow_ended` or the entry's own refusal). */
  reloginInFlight: string | null;
  /** The last J4 flow's one-shot incomplete notice (T U.2 point 3):
   * `"timeout"` (the deadline closed the window), `"user_close"`
   * (the user closed it), or `"unreachable"` (T U.9 point 2 — the
   * login page never loaded: the network/proxy could not reach the
   * platform; the notice renders the error face with the retry and
   * backup-method entries) when the last **add-lane** flow ended
   * `aborted`; `null` when the last flow landed `active`, none ran
   * yet, or the aborted flow belonged to the re-login lane (the
   * expired card's own inline button is that lane's recovery entry —
   * the header notice's retry entry would take the add lane and land a
   * new row). Dismissed by the notice's own close entry or replaced
   * by the next flow's outcome. A light inline feedback — never a
   * modal. */
  loginNotice: LoginOutcomeNotice | null;
}

/** The aborted outcome's grain the event carries (see
 * `LoginStateEvent.outcome`) — the notice's own copy keys on it. The
 * `unreachable` grain (T U.9) renders the notice's error face. */
export type LoginOutcomeNotice = "timeout" | "user_close" | "unreachable";

/** The initial state (the load's answer arrives as `accounts_loaded`). */
export function initialAccountsState(): AccountsState {
  return {
    accounts: [],
    editing: null,
    deleting: null,
    loginInFlight: false,
    pasting: null,
    pasteNotice: null,
    cookiesTxt: null,
    cookiesTxtNotice: null,
    reloginInFlight: null,
    loginNotice: null,
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One page event: IPC answers and user actions, in. */
export type AccountsEvent =
  | { type: "accounts_loaded"; accounts: AccountRecord[] }
  | { type: "login_window_opened" }
  | { type: "login_window_open_failed" }
  | { type: "login_flow_ended"; status: "active" | "aborted"; outcome: LoginOutcomeNotice | null }
  | { type: "login_notice_dismissed" }
  | { type: "session_expired"; account_id: string; platform: string }
  | { type: "relogin_started"; account_id: string }
  | { type: "relogin_window_failed" }
  | { type: "paste_dialog_opened" }
  | { type: "paste_dialog_closed" }
  | { type: "paste_draft_changed"; value: string }
  | { type: "paste_submit_started" }
  | { type: "paste_submit_succeeded"; account: AccountRecord; skipped_lines: number }
  | { type: "paste_submit_failed"; code: string }
  | { type: "cookies_txt_dialog_opened" }
  | { type: "cookies_txt_dialog_closed" }
  | { type: "cookies_txt_file_picked"; fileName: string }
  | {
      type: "cookies_txt_submit_succeeded";
      account: AccountRecord;
      imported: number;
      otherDomain: number;
      badLines: number[];
    }
  | { type: "cookies_txt_submit_failed"; code: string; lines: number[] }
  | { type: "label_edit_started"; account_id: string; label: string }
  | { type: "label_draft_changed"; value: string }
  | { type: "label_edit_canceled" }
  | { type: "label_save_started" }
  | { type: "label_save_succeeded"; account: AccountRecord }
  | { type: "label_save_failed"; code: string }
  | { type: "delete_preview_loaded"; preview: DeletePreview }
  | { type: "delete_dialog_closed" }
  | { type: "delete_confirm_started" }
  | { type: "delete_succeeded"; account_id: string }
  | { type: "delete_failed"; code: string };

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** The pure transition: one event in, one state out. */
export function accountsReducer(state: AccountsState, event: AccountsEvent): AccountsState {
  switch (event.type) {
    case "accounts_loaded":
      // A fresh list closes any open edit (its account may be gone)
      // but keeps the delete dialog open — the loaded list races the
      // in-flight delete, and the dialog's own outcome event closes
      // it. The J4 placeholder is the login flow's own state, not the
      // list's — it survives the refresh.
      return { ...state, accounts: event.accounts, editing: null };

    // -- the J4 login flow (FR-AC-01, window-scoped) -------------------

    case "login_window_opened":
      // Step 1 → 2: the window is up; the placeholder card shows.
      // A new attempt replaces the last flow's unfinished notice —
      // the retry entry it carried is about to run.
      return { ...state, loginInFlight: true, loginNotice: null };

    case "login_window_open_failed":
      // The window could not open (the page-level error shows); no
      // placeholder, no account.
      return { ...state, loginInFlight: false };

    case "login_flow_ended":
      // Step 2's end (landed → the refresh's accounts_loaded adds the
      // card) or E (abandoned/timed out → no ghost account: the
      // placeholder goes, the list is untouched). The re-login busy
      // face clears with it: the flow's own outcome event (active on
      // the same account id, or aborted — the row then keeps its
      // expired state until the next refresh lands). An aborted flow
      // leaves its one-shot incomplete notice (T U.2 point 3) — the
      // page's light feedback with the retry entry — **only on the
      // add lane**: a re-login outcome belongs to the expired card's
      // own lane, where the row's inline re-login button is the
      // correct recovery entry (the card is a persistent affordance;
      // the header notice's retry entry is the add lane's, which
      // would land a NEW row instead of recovering this one — the
      // T 3.2 recorded behavior). A landing clears any stale notice
      // either way.
      return {
        ...state,
        loginInFlight: false,
        reloginInFlight: null,
        loginNotice:
          event.status === "aborted" && state.reloginInFlight === null ? event.outcome : null,
      };

    case "login_notice_dismissed":
      // The notice's own close entry — one light feedback, seen once.
      return { ...state, loginNotice: null };

    // -- the session_expired reminder (T 3.3 / ACC-02) ---------------

    case "session_expired": {
      // The maintenance lane's announcement: the row's status flips to
      // expired in place (the badge renders immediately — an in-page
      // reminder, never a modal), and the page's own refresh re-queries
      // the audit facts. An unknown id (a row deleted between the
      // invalidation and the event) is a no-op.
      return {
        ...state,
        accounts: state.accounts.map((account) =>
          account.account_id === event.account_id
            ? { ...account, status: "expired" as const }
            : account,
        ),
      };
    }

    // -- the FR-AC-06-A2 re-login entry --------------------------------

    case "relogin_started":
      // The expired card's re-login button: the busy face shows on that
      // row until the login flow's own end event clears it. A fresh
      // attempt replaces any outstanding incomplete notice — the retry
      // entry it carried is about to run.
      return { ...state, reloginInFlight: event.account_id, editing: null, loginNotice: null };

    case "relogin_window_failed":
      // The window could not open (the page-level error shows); the
      // busy face clears, the row stays expired.
      return { ...state, reloginInFlight: null };

    // -- the paste dialog (FR-AC-02, the J4 variant) -------------------

    case "paste_dialog_opened":
      // Opening the dialog clears the last landing's note.
      return { ...state, pasting: { draft: "", busy: false, error: null }, pasteNotice: null };

    case "paste_dialog_closed":
      if (!state.pasting || state.pasting.busy) return state;
      return { ...state, pasting: null };

    case "paste_draft_changed":
      if (!state.pasting) return state;
      // A new draft clears the previous refusal's inline copy.
      return { ...state, pasting: { ...state.pasting, draft: event.value, error: null } };

    case "paste_submit_started":
      if (!state.pasting || state.pasting.busy) return state;
      return { ...state, pasting: { ...state.pasting, busy: true, error: null } };

    case "paste_submit_succeeded": {
      if (!state.pasting) return state;
      // The landed account heads the card list (newest first, the
      // refresh's own order); the dialog closes; the ignored-lines
      // note shows when the landing reported any.
      return {
        ...state,
        accounts: upsertAccount(state.accounts, event.account),
        pasting: null,
        pasteNotice: event.skipped_lines > 0 ? event.skipped_lines : null,
      };
    }

    case "paste_submit_failed":
      if (!state.pasting) return state;
      // The refusal stays inline in the open dialog (the draft
      // survives — recoverable, not discarded); each code renders its
      // own specific copy.
      return { ...state, pasting: { ...state.pasting, busy: false, error: event.code } };

    // -- the cookies.txt import dialog (FR-AC-03, the J4 variant) ------

    case "cookies_txt_dialog_opened":
      // Opening the dialog clears the last import's note.
      return {
        ...state,
        cookiesTxt: { fileName: null, busy: false, error: null, errorLines: [] },
        cookiesTxtNotice: null,
      };

    case "cookies_txt_dialog_closed":
      if (!state.cookiesTxt || state.cookiesTxt.busy) return state;
      return { ...state, cookiesTxt: null };

    case "cookies_txt_file_picked":
      if (!state.cookiesTxt || state.cookiesTxt.busy) return state;
      // Picking a file starts the import: the busy face shows, the
      // previous refusal's copy goes.
      return {
        ...state,
        cookiesTxt: { fileName: event.fileName, busy: true, error: null, errorLines: [] },
      };

    case "cookies_txt_submit_succeeded":
      if (!state.cookiesTxt) return state;
      // The landed account heads the card list (newest first, the
      // refresh's own order); the dialog closes; the note shows what
      // was imported and what was ignored.
      return {
        ...state,
        accounts: upsertAccount(state.accounts, event.account),
        cookiesTxt: null,
        cookiesTxtNotice: {
          imported: event.imported,
          otherDomain: event.otherDomain,
          badLines: event.badLines,
        },
      };

    case "cookies_txt_submit_failed":
      if (!state.cookiesTxt) return state;
      // The dialog stays open with the refusal's copy — the pick entry
      // stays reachable so the user can choose another file.
      return {
        ...state,
        cookiesTxt: {
          ...state.cookiesTxt,
          busy: false,
          error: event.code,
          errorLines: event.lines,
        },
      };

    // -- the label inline edit (H1) ------------------------------------

    case "label_edit_started": {
      if (state.deleting) return state;
      return {
        ...state,
        editing: {
          account_id: event.account_id,
          draft: event.label,
          saving: false,
          error: null,
        },
      };
    }

    case "label_draft_changed":
      if (!state.editing) return state;
      return { ...state, editing: { ...state.editing, draft: event.value, error: null } };

    case "label_edit_canceled":
      return { ...state, editing: null };

    case "label_save_started":
      if (!state.editing || state.editing.saving) return state;
      return { ...state, editing: { ...state.editing, saving: true, error: null } };

    case "label_save_succeeded": {
      if (!state.editing) return state;
      return {
        ...state,
        accounts: replaceAccount(state.accounts, event.account),
        editing: null,
      };
    }

    case "label_save_failed":
      if (!state.editing) return state;
      // The edit stays open with the refusal inline (the draft is
      // recoverable, not discarded).
      return { ...state, editing: { ...state.editing, saving: false, error: event.code } };

    case "delete_preview_loaded":
      // Opening the delete dialog closes any open label edit (one
      // modal surface at a time).
      return {
        ...state,
        editing: null,
        deleting: { preview: event.preview, busy: false, error: null },
      };

    case "delete_dialog_closed":
      if (state.deleting?.busy) return state;
      return { ...state, deleting: null };

    case "delete_confirm_started":
      if (!state.deleting || state.deleting.busy) return state;
      return { ...state, deleting: { ...state.deleting, busy: true, error: null } };

    case "delete_succeeded":
      return {
        ...state,
        accounts: removeAccount(state.accounts, event.account_id),
        deleting: null,
      };

    case "delete_failed":
      if (!state.deleting) return state;
      return { ...state, deleting: { ...state.deleting, busy: false, error: event.code } };
  }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/**
 * Normalizes and validates a label draft (H1's rules, the Rust use
 * case's mirror): surrounding whitespace trims away; the result must
 * be non-empty and at most {@link LABEL_MAX_CHARS} characters.
 * Returns the trimmed label, or `null` when the draft is invalid.
 */
export function validateLabelDraft(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) return null;
  if ([...trimmed].length > LABEL_MAX_CHARS) return null;
  return trimmed;
}

/** Whether the draft differs from the label it would replace. */
export function draftChanged(state: LabelEditState, label: string): boolean {
  return state.draft.trim() !== label;
}

/** Replaces one account's row (identity-preserving for memoization). */
export function replaceAccount(accounts: AccountRecord[], record: AccountRecord): AccountRecord[] {
  return accounts.map((account) => (account.account_id === record.account_id ? record : account));
}

/**
 * Adds or replaces one account's row, newest-first: a row the list
 * already carries updates in place (the paste landing of an existing
 * id — defensive); a new one heads the list (a fresh login is the
 * newest card, the refresh's own order).
 */
export function upsertAccount(accounts: AccountRecord[], record: AccountRecord): AccountRecord[] {
  if (accounts.some((account) => account.account_id === record.account_id)) {
    return replaceAccount(accounts, record);
  }
  return [record, ...accounts];
}

/** Removes one account's row. */
export function removeAccount(accounts: AccountRecord[], accountId: string): AccountRecord[] {
  return accounts.filter((account) => account.account_id !== accountId);
}

/** The badge tone for a session status (the card's status chip). */
export function statusTone(status: AccountRecord["status"]): "default" | "muted" | "danger" {
  switch (status) {
    case "active":
      return "default";
    case "expired":
      return "danger";
    case "logging_in":
    case "aborted":
      return "muted";
  }
}

/**
 * The audit timestamp's display text: a localized date-time when the
 * stamp exists, `null` when it does not (the page renders its "not
 * yet" copy). Pure — the locale comes from the host at render time.
 */
export function auditTimestamp(iso: string | null): string | null {
  if (!iso) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  return date.toLocaleString();
}
