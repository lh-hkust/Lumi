import type { LibraryEntryKey } from "@/lib/library-organize";
import type { CleanupOutcome, OrphanDeletion } from "@/lib/library-cleanup";

/**
 * The library cleanup pane's pure state machine (T 4.8 / FR-LB-09, the
 * `library-organize-state` pattern): the IA-05 confirmation dialog that
 * precedes every destructive cleanup, the busy / refusal faces of the
 * command behind it, and the one-line notice a completed cleanup leaves.
 *
 * Two entry points open the same dialog: the organize bar's Remove (a
 * selection) and the verify report's Remove-missing-records (the entries
 * whose files are gone); a third target is the verify report's orphan
 * Delete. The
 * component is thin wiring — IPC in, events out; every cleanup behavior
 * is pinned here as events in → state out. The backend is the authority
 * on every refusal (a stale entry, a locked file): the state only records
 * the stable code the engine answered with.
 *
 * FR-LB-09's default is kept in the state: an entry removal starts with
 * `deleteFiles` off — the files stay unless the user turns it on inside
 * the confirmation.
 */

// ---------------------------------------------------------------------------
// The dialog's target
// ---------------------------------------------------------------------------

/** What the confirmation is about — which cleanup the confirm runs. */
export type CleanupTarget =
  /** Remove library entries: a selection, or the verify report's missing
   * records (`source` picks the scope copy). `deleteFiles` is the user's
   * choice inside the dialog, off when it opens. */
  | {
      type: "entries";
      keys: LibraryEntryKey[];
      source: "selection" | "missing";
      deleteFiles: boolean;
    }
  /** Delete an orphan group's unregistered files. `fileCount` is the
   * count the report gave — the scope copy's number. */
  | { type: "orphan"; directory: string; fileCount: number };

/** The notice a completed cleanup leaves under the browse. */
export type CleanupNotice =
  | { type: "removed"; count: number; files: number }
  | { type: "orphan-deleted"; count: number; directory: string };

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The cleanup pane's state. */
export interface LibraryCleanupState {
  /** The confirmation showing, if any (one at a time). */
  dialog: CleanupTarget | null;
  /** The confirmed cleanup is in flight — the dialog's controls wait. */
  busy: boolean;
  /** The last refusal's stable code (the inline error copy). */
  errorCode: string | null;
  /** The last completed cleanup's notice; `null` once dismissed or when
   * the next dialog opens. */
  notice: CleanupNotice | null;
}

/** The events the page dispatches. */
export type LibraryCleanupEvent =
  /** The organize bar's Remove, or the verify report's remove-missing. */
  | { type: "entries-remove-requested"; keys: LibraryEntryKey[]; source: "selection" | "missing" }
  /** The verify report's orphan Delete. */
  | { type: "orphan-delete-requested"; directory: string; fileCount: number }
  /** The cancel / X / overlay close. */
  | { type: "dialog-closed" }
  /** The "also delete the files" switch moved. */
  | { type: "delete-files-toggled"; value: boolean }
  | { type: "confirm-started" }
  | { type: "confirm-succeeded"; notice: CleanupNotice }
  | { type: "confirm-failed"; code: string }
  /** The notice's own dismissal (or the browse's next refresh). */
  | { type: "notice-dismissed" };

/** The initial state: no dialog, no notice. */
export function initialCleanupState(): LibraryCleanupState {
  return { dialog: null, busy: false, errorCode: null, notice: null };
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/** The distinct keys, in first-appearance order. */
export function distinctCleanupKeys(keys: readonly LibraryEntryKey[]): LibraryEntryKey[] {
  const seen = new Set<string>();
  const distinct: LibraryEntryKey[] = [];
  for (const key of keys) {
    const id = `${key.platform}\u001F${key.work_id}`;
    if (!seen.has(id)) {
      seen.add(id);
      distinct.push({ platform: key.platform, work_id: key.work_id });
    }
  }
  return distinct;
}

/** The notice a landed removal outcome renders. */
export function removalNotice(outcome: CleanupOutcome, count: number): CleanupNotice {
  return { type: "removed", count, files: outcome.files_deleted };
}

/** The notice a landed orphan deletion renders. */
export function orphanNotice(outcome: OrphanDeletion, directory: string): CleanupNotice {
  return { type: "orphan-deleted", count: outcome.files_deleted, directory };
}

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** Applies one event. Pure: same state + event → same result. */
export function cleanupReducer(
  state: LibraryCleanupState,
  event: LibraryCleanupEvent,
): LibraryCleanupState {
  switch (event.type) {
    case "entries-remove-requested": {
      // An empty selection never opens a confirmation — there is nothing
      // to confirm. The files default to kept (FR-LB-09).
      const keys = distinctCleanupKeys(event.keys);
      if (keys.length === 0) return state;
      return {
        ...state,
        dialog: { type: "entries", keys, source: event.source, deleteFiles: false },
        busy: false,
        errorCode: null,
        notice: null,
      };
    }
    case "orphan-delete-requested":
      return {
        ...state,
        dialog: { type: "orphan", directory: event.directory, fileCount: event.fileCount },
        busy: false,
        errorCode: null,
        notice: null,
      };
    case "dialog-closed":
      // A confirmation in flight cannot be dismissed — its outcome event
      // is what closes it.
      if (state.dialog === null || state.busy) return state;
      return { ...state, dialog: null, errorCode: null };
    case "delete-files-toggled":
      if (state.dialog?.type !== "entries" || state.busy) return state;
      return { ...state, dialog: { ...state.dialog, deleteFiles: event.value } };
    case "confirm-started":
      if (state.dialog === null || state.busy) return state;
      return { ...state, busy: true, errorCode: null };
    case "confirm-succeeded":
      // The confirmation has done its single job: it closes, and the
      // notice it earned stays until dismissed.
      return { dialog: null, busy: false, errorCode: null, notice: event.notice };
    case "confirm-failed":
      // The dialog stays open with the refusal's copy — the target and
      // the files choice survive, so the user can read the reason, fix
      // it (close the program holding a file), and confirm again.
      if (state.dialog === null) return state;
      return { ...state, busy: false, errorCode: event.code };
    case "notice-dismissed":
      return state.notice === null ? state : { ...state, notice: null };
  }
}
