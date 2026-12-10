import { describe, expect, it } from "vitest";

import type { LibraryEntryOrganizeDto } from "@/lib/library-organize";
import {
  draftIsSubmittable,
  initialOrganizeState,
  keyId,
  keyOf,
  membershipAction,
  membershipState,
  organizeReducer,
  sameKey,
  selectionMembership,
  toggleKey,
  type LibraryOrganizeEvent,
  type LibraryOrganizeState,
} from "@/lib/library-organize-state";

// The organize pane's pure state machine (T U.17a, J8 steps 3–5): the
// multi-select mode and its selection, the dialogs, and the mutation
// faces are pinned here as events in → state out. The component is thin
// wiring (IPC in, events out).

/** One entry key on the douyin platform. */
function key(workId: string) {
  return { platform: "douyin", work_id: workId };
}

/** Drives the reducer from the initial state, returning the final one. */
function drive(events: LibraryOrganizeEvent[]): LibraryOrganizeState {
  return events.reduce(organizeReducer, initialOrganizeState());
}

/** Enters the mode and selects the given work ids. */
function selecting(...workIds: string[]): LibraryOrganizeState {
  return drive([
    { type: "mode-toggled" },
    ...workIds.map((workId) => ({ type: "entry-toggled" as const, key: key(workId) })),
  ]);
}

describe("the multi-select mode (J8 step 3)", () => {
  it("starts with no mode, no selection, and no dialog", () => {
    expect(initialOrganizeState()).toEqual({
      selecting: false,
      selected: [],
      dialog: null,
      draft: "",
      newDraft: "",
      busy: false,
      errorCode: null,
      revision: 0,
    });
  });

  it("toggles the mode on and off; leaving drops the selection and the dialog", () => {
    const on = drive([{ type: "mode-toggled" }]);
    expect(on.selecting).toBe(true);
    // Entering twice is not a third state.
    expect(drive([{ type: "mode-toggled" }, { type: "mode-toggled" }])).toEqual(
      initialOrganizeState(),
    );

    const busy = drive([
      { type: "mode-toggled" },
      { type: "entry-toggled", key: key("w1") },
      { type: "dialog-opened", dialog: { type: "tag" } },
      { type: "mutation-started" },
    ]);
    expect(busy.selected).toEqual([key("w1")]);
    expect(busy.busy).toBe(true);
    expect(organizeReducer(busy, { type: "mode-toggled" })).toEqual(initialOrganizeState());
  });

  it("toggles an entry in and out, only while the mode is on", () => {
    // Outside the mode a card toggle is not a selection.
    expect(drive([{ type: "entry-toggled", key: key("w1") }]).selected).toEqual([]);

    const selected = selecting("w1", "w2");
    expect(selected.selected).toEqual([key("w1"), key("w2")]);
    const toggled = organizeReducer(selected, { type: "entry-toggled", key: key("w1") });
    expect(toggled.selected).toEqual([key("w2")]);
    // Re-adding goes to the end (selection order).
    expect(organizeReducer(toggled, { type: "entry-toggled", key: key("w1") }).selected).toEqual([
      key("w2"),
      key("w1"),
    ]);
  });

  it("replaces the selection (select every match) with the distinct keys in order", () => {
    const state = organizeReducer(selecting("w9"), {
      type: "selection-replaced",
      keys: [key("w1"), key("w2"), key("w1"), key("w3")],
    });
    expect(state.selected).toEqual([key("w1"), key("w2"), key("w3")]);
  });

  it("clears the selection, as a no-op when it is already empty", () => {
    const state = selecting("w1", "w2");
    const cleared = organizeReducer(state, { type: "selection-cleared" });
    expect(cleared.selected).toEqual([]);
    expect(cleared.selecting).toBe(true);
    expect(organizeReducer(cleared, { type: "selection-cleared" })).toBe(cleared);
  });
});

describe("the dialogs (J8 steps 4a/4b and the prompts)", () => {
  it("opens a membership editor over the current selection", () => {
    const state = organizeReducer(selecting("w1"), {
      type: "dialog-opened",
      dialog: { type: "group" },
    });
    expect(state.dialog).toEqual({ type: "group" });
    expect(state.selected).toEqual([key("w1")]);
    expect(state.selecting).toBe(true);
  });

  it("refuses to open a membership editor with nothing selected", () => {
    const state = drive([{ type: "mode-toggled" }]);
    expect(organizeReducer(state, { type: "dialog-opened", dialog: { type: "tag" } })).toBe(state);
  });

  it("a single card's direct action makes that entry the selection, outside the mode", () => {
    // A stale multi-selection is replaced, not extended.
    const state = organizeReducer(selecting("w1", "w2"), {
      type: "dialog-opened",
      dialog: { type: "tag" },
      keys: [key("w7")],
    });
    expect(state.selected).toEqual([key("w7")]);
    expect(state.selecting).toBe(true);

    const single = organizeReducer(initialOrganizeState(), {
      type: "dialog-opened",
      dialog: { type: "tag" },
      keys: [key("w7")],
    });
    expect(single.selecting).toBe(false);
    expect(single.selected).toEqual([key("w7")]);
    // An empty key list edits nothing.
    expect(
      organizeReducer(initialOrganizeState(), {
        type: "dialog-opened",
        dialog: { type: "tag" },
        keys: [],
      }).dialog,
    ).toBeNull();
  });

  it("opens the rename prompt on the current name and the other prompts empty", () => {
    const renamed = drive([
      { type: "dialog-opened", dialog: { type: "rename", kind: "tag", id: 4, name: "before" } },
    ]);
    expect(renamed.draft).toBe("before");
    expect(renamed.dialog).toEqual({ type: "rename", kind: "tag", id: 4, name: "before" });
    expect(drive([{ type: "dialog-opened", dialog: { type: "create-group" } }]).draft).toBe("");
    const deleted = drive([
      {
        type: "dialog-opened",
        dialog: { type: "delete", kind: "group", id: 2, name: "trips", count: 5 },
      },
    ]);
    expect(deleted.dialog).toEqual({
      type: "delete",
      kind: "group",
      id: 2,
      name: "trips",
      count: 5,
    });
  });

  it("closing releases a single card's selection but keeps a multi-selection", () => {
    const single = organizeReducer(
      drive([{ type: "dialog-opened", dialog: { type: "tag" }, keys: [key("w1")] }]),
      { type: "dialog-closed" },
    );
    expect(single.dialog).toBeNull();
    expect(single.selected).toEqual([]);

    const multi = organizeReducer(
      drive([
        { type: "mode-toggled" },
        { type: "entry-toggled", key: key("w1") },
        { type: "dialog-opened", dialog: { type: "tag" } },
      ]),
      { type: "dialog-closed" },
    );
    expect(multi.selected).toEqual([key("w1")]);
    expect(multi.selecting).toBe(true);
  });
});

describe("a mutation's faces (busy → the engine's verdict)", () => {
  it("a refusal keeps the dialog, the drafts, and the selection, and records the code", () => {
    const refused = drive([
      { type: "dialog-opened", dialog: { type: "rename", kind: "tag", id: 4, name: "before" } },
      { type: "draft-changed", value: "taken" },
      { type: "mutation-started" },
      { type: "mutation-failed", code: "name_taken" },
    ]);
    expect(refused.busy).toBe(false);
    expect(refused.errorCode).toBe("name_taken");
    expect(refused.dialog).not.toBeNull();
    expect(refused.draft).toBe("taken");
  });

  it("typing after a refusal clears the stale error; the drafts reset with the dialog", () => {
    const refused = drive([
      { type: "dialog-opened", dialog: { type: "create-group" } },
      { type: "mutation-started" },
      { type: "mutation-failed", code: "name_empty" },
    ]);
    const typed = organizeReducer(refused, { type: "draft-changed", value: "a" });
    expect(typed.errorCode).toBeNull();
    expect(typed.draft).toBe("a");

    const succeeded = drive([
      { type: "mode-toggled" },
      { type: "entry-toggled", key: key("w1") },
      { type: "dialog-opened", dialog: { type: "tag" } },
      { type: "new-draft-changed", value: "new tag" },
      { type: "mutation-started" },
      { type: "mutation-succeeded" },
    ]);
    // A membership editor stays open for the next toggle; its new-name
    // input empties and the revision bump tells it to re-read the engine.
    expect(succeeded).toMatchObject({
      busy: false,
      errorCode: null,
      revision: 1,
      dialog: { type: "tag" },
      newDraft: "",
      selecting: true,
      selected: [key("w1")],
    });
  });

  it("a single-job dialog closes on success and releases a single card's selection", () => {
    const renamed = drive([
      {
        type: "dialog-opened",
        dialog: { type: "rename", kind: "tag", id: 4, name: "old" },
        keys: [],
      },
      { type: "draft-changed", value: "new" },
      { type: "mutation-started" },
      { type: "mutation-succeeded" },
    ]);
    expect(renamed.dialog).toBeNull();
    expect(renamed.selected).toEqual([]);
  });

  it("a single card's membership editor stays open with its selection until it is closed", () => {
    const edited = drive([
      { type: "dialog-opened", dialog: { type: "group" }, keys: [key("w1")] },
      { type: "mutation-started" },
      { type: "mutation-succeeded" },
    ]);
    expect(edited.dialog).toEqual({ type: "group" });
    expect(edited.selected).toEqual([key("w1")]);
    expect(edited.selecting).toBe(false);
    const closed = organizeReducer(edited, { type: "dialog-closed" });
    expect(closed.dialog).toBeNull();
    expect(closed.selected).toEqual([]);
  });

  it("ignores draft edits while no dialog is showing", () => {
    const state = initialOrganizeState();
    expect(organizeReducer(state, { type: "draft-changed", value: "x" })).toBe(state);
    expect(organizeReducer(state, { type: "new-draft-changed", value: "x" })).toBe(state);
  });
});

describe("the key helpers", () => {
  it("keys an entry, ids a key, compares, and toggles", () => {
    const entry = {
      platform: "tiktok",
      work_id: "w1",
      author_name: "Author",
      author_id: null,
      title: null,
      description: null,
      published_at: null,
      media_type: "video",
      mode: null,
      recorded_at: "",
      files: [],
      tags: [],
      groups: [],
    };
    expect(keyOf(entry)).toEqual({ platform: "tiktok", work_id: "w1" });
    expect(keyId(key("w1"))).not.toBe(keyId(key("w2")));
    expect(sameKey(key("w1"), key("w1"))).toBe(true);
    expect(sameKey(key("w1"), { platform: "tiktok", work_id: "w1" })).toBe(false);
    expect(toggleKey([key("w1")], key("w2"))).toEqual([key("w1"), key("w2")]);
    expect(toggleKey([key("w1"), key("w2")], key("w1"))).toEqual([key("w2")]);
  });

  it("submits a name draft only when it has content", () => {
    expect(draftIsSubmittable("   ")).toBe(false);
    expect(draftIsSubmittable("")).toBe(false);
    expect(draftIsSubmittable(" name ")).toBe(true);
  });
});

describe("the membership reading (the dialogs' toggle state)", () => {
  it("collapses per-entry flags into all / some / none", () => {
    expect(membershipState([])).toBe("none");
    expect(membershipState([true, true])).toBe("all");
    expect(membershipState([true, false])).toBe("some");
    expect(membershipState([false, false])).toBe("none");
  });

  it("only a fully carried tag / group removes on click; everything else adds", () => {
    expect(membershipAction("all")).toBe("remove");
    expect(membershipAction("some")).toBe("add");
    expect(membershipAction("none")).toBe("add");
  });

  it("scores every tag and group of the description over the whole selection", () => {
    const described: LibraryEntryOrganizeDto[] = [
      { platform: "douyin", work_id: "w1", tags: ["a", "b"], groups: [1] },
      { platform: "douyin", work_id: "w2", tags: ["b"], groups: [1, 2] },
      { platform: "douyin", work_id: "w3", tags: [], groups: [] },
    ];
    const membership = selectionMembership(described);
    expect(membership.count).toBe(3);
    expect(membership.tags.get("a")).toBe("some");
    expect(membership.tags.get("b")).toBe("some");
    expect(membership.tags.has("c")).toBe(false);
    expect(membership.groups.get(1)).toBe("some");
    expect(membership.groups.get(2)).toBe("some");

    const all = selectionMembership([
      { platform: "douyin", work_id: "w1", tags: ["a"], groups: [1] },
      { platform: "douyin", work_id: "w2", tags: ["a"], groups: [1] },
    ]);
    expect(all.tags.get("a")).toBe("all");
    expect(all.groups.get(1)).toBe("all");
  });
});
