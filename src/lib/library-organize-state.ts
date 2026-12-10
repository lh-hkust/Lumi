import type { LibraryEntryDto } from "@/lib/library";
import type { LibraryEntryKey, LibraryEntryOrganizeDto } from "@/lib/library-organize";

/**
 * The library organize pane's pure state machine (T U.17a / FR-LB-10 +
 * FR-LB-11, J8 steps 3–5; the `library-browse-state` pattern): the
 * multi-select mode and its selection, the dialog showing over the browse
 * (the tag / group membership editors, the name prompt, the IA-05 delete
 * confirmation), and the busy / refusal faces of a mutation.
 *
 * The component is thin wiring — IPC in, events out; every organize
 * behavior is pinned here as events in → state out. The backend is the
 * authority on every refusal (a duplicate name, a stale entry): the state
 * only records the stable code the engine answered with.
 */

// ---------------------------------------------------------------------------
// Keys — the `(platform, work_id)` identity of a selected entry
// ---------------------------------------------------------------------------

/** The separator inside a selection id (a character no platform code or
 * work id carries). */
const KEY_SEPARATOR = "\u001F";

/** The selection's id for one entry key (equality and Set membership). */
export function keyId(key: LibraryEntryKey): string {
  return `${key.platform}${KEY_SEPARATOR}${key.work_id}`;
}

/** The key of one browse row. */
export function keyOf(entry: LibraryEntryDto): LibraryEntryKey {
  return { platform: entry.platform, work_id: entry.work_id };
}

/** Whether two keys name the same entry. */
export function sameKey(a: LibraryEntryKey, b: LibraryEntryKey): boolean {
  return a.platform === b.platform && a.work_id === b.work_id;
}

/** The distinct keys, in first-appearance order. */
function distinctKeys(keys: readonly LibraryEntryKey[]): LibraryEntryKey[] {
  const seen = new Set<string>();
  const distinct: LibraryEntryKey[] = [];
  for (const key of keys) {
    const id = keyId(key);
    if (!seen.has(id)) {
      seen.add(id);
      distinct.push(key);
    }
  }
  return distinct;
}

/** The selection with one key toggled (added, or removed when present). */
export function toggleKey(
  selected: readonly LibraryEntryKey[],
  key: LibraryEntryKey,
): LibraryEntryKey[] {
  return selected.some((chosen) => sameKey(chosen, key))
    ? selected.filter((chosen) => !sameKey(chosen, key))
    : [...selected, key];
}

// ---------------------------------------------------------------------------
// Membership — what the tag / group dialogs show for the selection
// ---------------------------------------------------------------------------

/**
 * How much of the selection carries one tag / belongs to one group.
 * `some` is the mixed state: the click direction is always "add" there,
 * the non-destructive reading; a second click then removes.
 */
export type MembershipState = "all" | "some" | "none";

/** The membership of every tag / group the dialogs list, for a selection. */
export interface SelectionMembership {
  /** Tag name → how much of the selection carries it. */
  tags: Map<string, MembershipState>;
  /** Group id → how much of the selection belongs to it. */
  groups: Map<number, MembershipState>;
  /** How many entries the description covers (the selection's size). */
  count: number;
}

/** Collapses per-entry flags into the three-state reading. An empty
 * selection carries nothing. */
export function membershipState(flags: readonly boolean[]): MembershipState {
  if (flags.length === 0) return "none";
  if (flags.every(Boolean)) return "all";
  if (flags.some(Boolean)) return "some";
  return "none";
}

/** What a click on a tag / group does for the selection. */
export function membershipAction(state: MembershipState): "add" | "remove" {
  return state === "all" ? "remove" : "add";
}

/** The selection's membership, read off the engine's description rows:
 * one pass per dimension — every tag name / group id the description
 * mentions is scored over the whole selection. */
export function selectionMembership(
  described: readonly LibraryEntryOrganizeDto[],
): SelectionMembership {
  const tags = new Map<string, MembershipState>();
  const groups = new Map<number, MembershipState>();
  const tagNames = new Set(described.flatMap((row) => row.tags));
  for (const name of tagNames) {
    tags.set(name, membershipState(described.map((row) => row.tags.includes(name))));
  }
  const groupIds = new Set(described.flatMap((row) => row.groups));
  for (const id of groupIds) {
    groups.set(id, membershipState(described.map((row) => row.groups.includes(id))));
  }
  return { tags, groups, count: described.length };
}

// ---------------------------------------------------------------------------
// The dialogs
// ---------------------------------------------------------------------------

/** Which organization dimension a prompt or confirmation acts on. */
export type OrganizeKind = "tag" | "group";

/** The dialog showing over the browse — at most one. */
export type OrganizeDialog =
  /** The tag membership editor for the selection (J8 step 4a). */
  | { type: "tag" }
  /** The group membership editor for the selection (J8 step 4b). */
  | { type: "group" }
  /** The tag manager (rename / delete the library's tags). */
  | { type: "manage-tags" }
  /** The new-group name prompt. */
  | { type: "create-group" }
  /** The rename prompt (a tag or a group), opened on the current name. */
  | { type: "rename"; kind: OrganizeKind; id: number; name: string }
  /** The IA-05 delete confirmation (a tag or a group). `count` is the
   * live member count the copy names as the affected scope. */
  | { type: "delete"; kind: OrganizeKind; id: number; name: string; count: number };

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The organize pane's state. */
export interface LibraryOrganizeState {
  /** Whether the multi-select mode is on (J8 step 3). */
  selecting: boolean;
  /** The selected entries, in selection order. A single card's direct
   * action holds exactly that one entry here, with `selecting` off. */
  selected: LibraryEntryKey[];
  /** The dialog showing, if any. */
  dialog: OrganizeDialog | null;
  /** The name prompt's draft (rename / create group). */
  draft: string;
  /** The new-tag / new-group input inside a membership dialog. */
  newDraft: string;
  /** A mutation is in flight — the dialog's controls wait. */
  busy: boolean;
  /** The last refusal's stable code (the inline error copy). */
  errorCode: string | null;
  /** Bumped by every successful mutation — the membership dialog's cue
   * to re-read the engine (its chips show the tags / groups the
   * selection carries *now*). */
  revision: number;
}

/** The events the page dispatches. */
export type LibraryOrganizeEvent =
  | { type: "mode-toggled" }
  | { type: "entry-toggled"; key: LibraryEntryKey }
  /** The selection becomes exactly these keys ("select every match"). */
  | { type: "selection-replaced"; keys: LibraryEntryKey[] }
  | { type: "selection-cleared" }
  /** A dialog opens. A tag / group dialog opened with `keys` (a card's
   * direct action) makes them the selection; without, it edits the
   * current selection. A membership dialog with nothing selected is a
   * no-op — there is nothing to edit. */
  | { type: "dialog-opened"; dialog: OrganizeDialog; keys?: LibraryEntryKey[] }
  | { type: "dialog-closed" }
  | { type: "draft-changed"; value: string }
  | { type: "new-draft-changed"; value: string }
  | { type: "mutation-started" }
  | { type: "mutation-failed"; code: string }
  | { type: "mutation-succeeded" };

/** The initial state: no mode, no selection, no dialog. */
export function initialOrganizeState(): LibraryOrganizeState {
  return {
    selecting: false,
    selected: [],
    dialog: null,
    draft: "",
    newDraft: "",
    busy: false,
    errorCode: null,
    revision: 0,
  };
}

/** The draft a dialog opens with: the rename prompt on the current name,
 * every other prompt empty. */
function openingDraft(dialog: OrganizeDialog): string {
  return dialog.type === "rename" ? dialog.name : "";
}

/** True when a name draft has something to submit (the engine decides
 * everything else — duplicates, length, staleness). */
export function draftIsSubmittable(draft: string): boolean {
  return draft.trim() !== "";
}

/** Applies one event. Pure: same state + event → same result. */
export function organizeReducer(
  state: LibraryOrganizeState,
  event: LibraryOrganizeEvent,
): LibraryOrganizeState {
  switch (event.type) {
    case "mode-toggled":
      // Leaving the mode drops the selection and closes any dialog; the
      // browse itself (filters, scroll) is untouched.
      return state.selecting ? initialOrganizeState() : { ...state, selecting: true };
    case "entry-toggled":
      if (!state.selecting) return state;
      return { ...state, selected: toggleKey(state.selected, event.key) };
    case "selection-replaced":
      return { ...state, selected: distinctKeys(event.keys) };
    case "selection-cleared":
      return state.selected.length === 0 ? state : { ...state, selected: [] };
    case "dialog-opened": {
      const editing = event.dialog.type === "tag" || event.dialog.type === "group";
      const keys = editing ? distinctKeys(event.keys ?? state.selected) : state.selected;
      // A membership dialog needs entries to edit.
      if (editing && keys.length === 0) return state;
      return {
        ...state,
        dialog: event.dialog,
        selected: keys,
        draft: openingDraft(event.dialog),
        newDraft: "",
        errorCode: null,
      };
    }
    case "dialog-closed":
      if (state.dialog === null && !state.busy && state.errorCode === null) return state;
      // A single card's direct action releases its one-entry selection.
      return {
        ...state,
        dialog: null,
        draft: "",
        newDraft: "",
        busy: false,
        errorCode: null,
        selected: state.selecting ? state.selected : [],
      };
    case "draft-changed":
      // Typing after a refusal clears the stale error (a new attempt).
      if (state.dialog === null) return state;
      return { ...state, draft: event.value, errorCode: null };
    case "new-draft-changed":
      if (state.dialog === null) return state;
      return { ...state, newDraft: event.value, errorCode: null };
    case "mutation-started":
      return { ...state, busy: true, errorCode: null };
    case "mutation-failed":
      // The dialog stays open with the refusal's copy; the drafts and the
      // selection survive, so the user can correct and retry.
      return { ...state, busy: false, errorCode: event.code };
    case "mutation-succeeded": {
      // A membership editor stays open for the next toggle — its chips
      // re-read the engine through the revision bump. Every other dialog
      // (the name prompt, the delete confirmation) has done its single
      // job and closes.
      const editing = state.dialog?.type === "tag" || state.dialog?.type === "group";
      return {
        ...state,
        busy: false,
        errorCode: null,
        revision: state.revision + 1,
        newDraft: "",
        dialog: editing ? state.dialog : null,
        draft: editing ? state.draft : "",
        selected: state.selecting || editing ? state.selected : [],
      };
    }
  }
}
