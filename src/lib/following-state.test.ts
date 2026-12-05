import { describe, expect, it } from "vitest";

import type { FollowedAuthor } from "@/lib/acquisition";
import {
  canLoadMore,
  initialFollowingState,
  followingReducer,
  selectedAuthors,
  selectedCount,
  showingSkeleton,
  visibleAuthors,
  type FollowingSelectionState,
} from "@/lib/following-state";

// The J7 selection state machine's scenario matrix (T 3.5 / FR-DL-07):
// the paged walk, the search filter, the checked set, the J7-E lane
// (the login failure keeping every loaded author), the load-more
// faces, and the create lifecycle — headless, per the phase's test
// strategy (the `accounts-state.test.ts` pattern).

/** One fixture author card. */
function author(ordinal: number): FollowedAuthor {
  const names = ["Aurora", "North", "Mist", "Beacon"];
  return {
    profile: {
      author_id: `follow-${ordinal}`,
      nickname: `followed author ${names[ordinal % names.length]}`,
      avatar_url: `http://localhost/avatar-${ordinal}.jpg`,
      bio: `bio ${ordinal}`,
    },
    posts_url: `https://fixture.local/author/follow-${ordinal}`,
  };
}

/** A fresh open dialog (J7 step 1 in flight). */
function opened(): FollowingSelectionState {
  return followingReducer(initialFollowingState(), {
    type: "dialog_opened",
    account_id: "acc-1",
    account_label: "demo account",
  });
}

describe("the J7 pull walk", () => {
  it("opens with the FB-02 skeleton face (nothing loaded, first page in flight)", () => {
    const state = opened();
    expect(showingSkeleton(state)).toBe(true);
    expect(state.accountId).toBe("acc-1");
    expect(state.opening).toBe(true);
    // A closed dialog shows nothing.
    expect(showingSkeleton(initialFollowingState())).toBe(false);
  });

  it("appends pages in order and keeps the walk's cursor (incremental loading)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1)],
      next_cursor: "page-2",
    });
    expect(state.authors).toHaveLength(2);
    expect(state.cursor).toBe("page-2");
    expect(showingSkeleton(state)).toBe(false);
    expect(canLoadMore(state)).toBe(true);

    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(2), author(3)],
      next_cursor: null,
    });
    expect(state.authors).toHaveLength(4);
    expect(state.cursor).toBeNull();
    expect(canLoadMore(state)).toBe(false);
  });

  it("de-duplicates a repeated entry defensively (the walk tolerates a platform repeat)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0)],
      next_cursor: "2",
    });
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1)],
      next_cursor: null,
    });
    expect(state.authors.map((a) => a.profile.author_id)).toEqual(["follow-0", "follow-1"]);
  });

  it("maps the load-more face onto the busy flag and back", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0)],
      next_cursor: "page-2",
    });
    state = followingReducer(state, { type: "load_more_started" });
    expect(state.loadingMore).toBe(true);
    expect(canLoadMore(state)).toBe(false);
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(1)],
      next_cursor: null,
    });
    expect(state.loadingMore).toBe(false);
  });

  it("clears both busy faces on a failure (the retry stays available)", () => {
    let state = opened();
    state = followingReducer(state, { type: "load_more_started" });
    state = followingReducer(state, { type: "page_failed", code: "network" });
    expect(state.opening).toBe(false);
    expect(state.loadingMore).toBe(false);
    expect(state.loadError).toBe("network");
    // The retryable family keeps the walk's cursor.
    expect(state.cursor).toBeNull();
    expect(state.loginExpired).toBe(false);
  });
});

describe("the J7-E lane (login expired mid-pull)", () => {
  it("raises the banner and KEEPS every loaded author and the checked set", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1)],
      next_cursor: "page-2",
    });
    state = followingReducer(state, { type: "author_toggled", author_id: "follow-1" });
    state = followingReducer(state, { type: "page_failed", code: "login_expired" });
    // The core rule: the banner raises, nothing clears.
    expect(state.loginExpired).toBe(true);
    expect(state.authors).toHaveLength(2);
    expect(selectedCount(state)).toBe(1);
    expect(visibleAuthors(state)).toHaveLength(2);
    // The walk stops behind the banner (the load-more hides).
    expect(canLoadMore(state)).toBe(false);
    expect(state.loadError).toBeNull();
  });

  it("still allows checking more loaded authors while the banner is up", () => {
    // The expansion needs no session — a J7-E state never blocks the
    // create path on the checked set.
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1)],
      next_cursor: null,
    });
    state = followingReducer(state, { type: "page_failed", code: "login_expired" });
    state = followingReducer(state, { type: "author_toggled", author_id: "follow-0" });
    expect(selectedCount(state)).toBe(1);
    expect(canLoadMore(state)).toBe(false);
  });
});

describe("the local search filter (J7 step 2)", () => {
  it("filters the loaded set by nickname, case-insensitively, and resets on clear", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1), author(2)],
      next_cursor: null,
    });
    state = followingReducer(state, { type: "search_changed", value: "Mist" });
    expect(visibleAuthors(state).map((a) => a.profile.author_id)).toEqual(["follow-2"]);
    // The id matches too.
    state = followingReducer(state, { type: "search_changed", value: "FOLLOW-1" });
    expect(visibleAuthors(state).map((a) => a.profile.author_id)).toEqual(["follow-1"]);
    // No match → the empty view (distinct from nothing loaded).
    state = followingReducer(state, { type: "search_changed", value: "no-such-name" });
    expect(visibleAuthors(state)).toHaveLength(0);
    expect(state.authors).toHaveLength(3);
    // Clearing shows everything again.
    state = followingReducer(state, { type: "search_changed", value: "" });
    expect(visibleAuthors(state)).toHaveLength(3);
  });

  it("keeps the checked set across search edits (hidden cards stay checked)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1)],
      next_cursor: null,
    });
    state = followingReducer(state, { type: "author_toggled", author_id: "follow-0" });
    state = followingReducer(state, { type: "search_changed", value: "North" });
    expect(visibleAuthors(state)).toHaveLength(1);
    expect(selectedCount(state)).toBe(1);
    expect(selectedAuthors(state).map((a) => a.profile.author_id)).toEqual(["follow-0"]);
  });
});

describe("the create lifecycle (J7 step 4)", () => {
  function checked(): FollowingSelectionState {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0), author(1), author(2)],
      next_cursor: null,
    });
    state = followingReducer(state, { type: "author_toggled", author_id: "follow-1" });
    state = followingReducer(state, { type: "author_toggled", author_id: "follow-2" });
    return state;
  }

  it("reports the selection in grid order and toggles off cleanly", () => {
    const state = checked();
    expect(selectedAuthors(state).map((a) => a.profile.author_id)).toEqual([
      "follow-1",
      "follow-2",
    ]);
    const cleared = followingReducer(state, { type: "author_toggled", author_id: "follow-1" });
    expect(selectedCount(cleared)).toBe(1);
  });

  it("maps the busy face and the refusal inline (FB-03)", () => {
    let state = followingReducer(checked(), { type: "create_started" });
    expect(state.creating).toBe(true);
    state = followingReducer(state, { type: "create_failed", code: "no_content_selected" });
    expect(state.creating).toBe(false);
    expect(state.createError).toBe("no_content_selected");
    // The dialog stays open with its selection.
    expect(selectedCount(state)).toBe(2);
  });

  it("closes the dialog on success (the page navigates and toasts)", () => {
    const state = followingReducer(checked(), { type: "create_started" });
    const done = followingReducer(state, { type: "create_succeeded", count: 2 });
    expect(done.accountId).toBeNull();
    expect(done.authors).toHaveLength(0);
    expect(done.selected.size).toBe(0);
  });

  it("resets the whole state on close", () => {
    const state = followingReducer(checked(), { type: "dialog_closed" });
    expect(state).toEqual(initialFollowingState());
  });
});
