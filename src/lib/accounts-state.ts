/**
 * The accounts page's state machine (T 3.1 / FR-AC-04 — L3-testable
 * core): the card list, the label inline-edit flow (H1), and the
 * delete-confirmation flow (IA-05 / A2).
 *
 * Extracted from the page on purpose (the phase's test strategy, the
 * `library-browse-state` pattern): the label rules and the
 * edit/delete transitions are pure functions of events, so the
 * scenario matrix runs headless in vitest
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

/** The accounts page's state. */
export interface AccountsState {
  /** Every account card, the list command's answer. */
  accounts: AccountRecord[];
  /** The open label edit, if any (one at a time). */
  editing: LabelEditState | null;
  /** The open delete dialog, if any. */
  deleting: DeleteDialogState | null;
}

/** The initial state (the load's answer arrives as `accounts_loaded`). */
export function initialAccountsState(): AccountsState {
  return { accounts: [], editing: null, deleting: null };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One page event: IPC answers and user actions, in. */
export type AccountsEvent =
  | { type: "accounts_loaded"; accounts: AccountRecord[] }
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
      // it.
      return { ...state, accounts: event.accounts, editing: null };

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
export function replaceAccount(
  accounts: AccountRecord[],
  record: AccountRecord,
): AccountRecord[] {
  return accounts.map((account) => (account.account_id === record.account_id ? record : account));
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
