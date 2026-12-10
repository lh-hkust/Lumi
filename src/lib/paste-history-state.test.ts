import { describe, expect, it } from "vitest";

import { freshInstallOptions } from "@/lib/acquisition";
import { initialJourneyState, journeyReducer, type JourneyState } from "@/lib/journey-state";
import {
  historyBlurred,
  historyCommitUrl,
  historyDismissed,
  historyFocused,
  historyInputSet,
  historyKeyDown,
  initialPasteHistoryMenuState,
  type PasteHistoryMenuState,
} from "@/lib/paste-history-state";

// The U14-A2/A3 scenarios (T U.14 test strategy): the history dropdown's
// pure machine — the open-condition table (U14-A2: the focused empty bar
// with recorded history expands; a non-empty bar, a zero-history bar, and
// an unfocused bar never do) and the selection table (U14-A3: the
// keyboard navigation over the open list, the commit's text-set fill, and
// the closed menu leaving every key to the input's native behavior).

/** A three-entry recorded history (the dropdown's rows). */
const HISTORY = ["https://v.douyin.com/a/", "https://v.douyin.com/b/", "https://v.douyin.com/c/"];

/** An open, focused menu with the given active index. */
function openMenu(activeIndex = -1): PasteHistoryMenuState {
  return { focused: true, open: true, activeIndex };
}

// ---------------------------------------------------------------------------
// U14-A2 — the open conditions
// ---------------------------------------------------------------------------

describe("U14-A2: the dropdown's open conditions", () => {
  it("focus expands an empty bar with recorded history", () => {
    expect(historyFocused("", HISTORY.length)).toEqual({
      focused: true,
      open: true,
      activeIndex: -1,
    });
  });

  it("focus on a non-empty bar never expands (typing is the paste journey, never filtering)", () => {
    const menu = historyFocused("https://v.douyin.com/x/", HISTORY.length);
    expect(menu.open).toBe(false);
  });

  it("focus on an empty bar with zero history never expands", () => {
    expect(historyFocused("", 0).open).toBe(false);
  });

  it("text changes never open an unfocused bar", () => {
    const menu = initialPasteHistoryMenuState();
    expect(historyInputSet(menu, "", HISTORY.length).open).toBe(false);
  });

  it("a focused cleared bar re-expands, any text closes", () => {
    let menu = historyFocused("", HISTORY.length);
    expect(menu.open).toBe(true);
    menu = historyInputSet(menu, "https://v.douyin.com/x/", HISTORY.length);
    expect(menu.open).toBe(false);
    menu = historyInputSet(menu, "", HISTORY.length);
    expect(menu.open).toBe(true);
  });

  it("focus lost closes an open dropdown", () => {
    expect(historyBlurred()).toEqual({ focused: false, open: false, activeIndex: -1 });
  });

  it("Escape dismisses until the next text change or refocus", () => {
    let menu = historyDismissed(openMenu(1));
    expect(menu).toEqual({ focused: true, open: false, activeIndex: -1 });
    // Still dismissed while nothing changes.
    menu = historyKeyDown(menu, "ArrowDown", HISTORY.length).state;
    expect(menu.open).toBe(false);
    // A text change (the user clears the bar) re-derives the open arm.
    menu = historyInputSet(menu, "", HISTORY.length);
    expect(menu.open).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// U14-A3 — the keyboard selection over the open list
// ---------------------------------------------------------------------------

describe("U14-A3: the keyboard selection", () => {
  it("ArrowDown moves down from none and wraps at the bottom", () => {
    let menu = openMenu();
    for (const expected of [0, 1, 2, 0]) {
      menu = historyKeyDown(menu, "ArrowDown", HISTORY.length).state;
      expect(menu.activeIndex).toBe(expected);
    }
  });

  it("ArrowUp starts at the last entry and wraps at the top", () => {
    let menu = openMenu();
    for (const expected of [2, 1, 0, 2]) {
      menu = historyKeyDown(menu, "ArrowUp", HISTORY.length).state;
      expect(menu.activeIndex).toBe(expected);
    }
  });

  it("Home and End jump to the ends", () => {
    const home = historyKeyDown(openMenu(1), "Home", HISTORY.length).state;
    expect(home.activeIndex).toBe(0);
    const end = historyKeyDown(openMenu(1), "End", HISTORY.length).state;
    expect(end.activeIndex).toBe(2);
  });

  it("Enter commits the active entry and closes the dropdown", () => {
    const { state, effect } = historyKeyDown(openMenu(1), "Enter", HISTORY.length);
    expect(effect).toEqual({ type: "commit", index: 1 });
    expect(state).toEqual({ focused: true, open: false, activeIndex: -1 });
  });

  it("Enter with no active entry closes without committing", () => {
    const { state, effect } = historyKeyDown(openMenu(), "Enter", HISTORY.length);
    expect(effect).toEqual({ type: "close" });
    expect(state.open).toBe(false);
  });

  it("Escape closes the open dropdown", () => {
    const { state, effect } = historyKeyDown(openMenu(0), "Escape", HISTORY.length);
    expect(effect).toBeNull();
    expect(state.open).toBe(false);
  });

  it("a closed menu ignores every key (the input's native keys stay)", () => {
    const closed = historyBlurred();
    for (const key of ["Enter", "ArrowDown", "ArrowUp", "Escape", "Home"]) {
      const outcome = historyKeyDown(closed, key, HISTORY.length);
      expect(outcome.state).toBe(closed);
      expect(outcome.effect).toBeNull();
    }
  });

  it("typing keys on an open menu stay native (the text change closes it)", () => {
    const menu = openMenu(1);
    const outcome = historyKeyDown(menu, "x", HISTORY.length);
    expect(outcome.state).toBe(menu);
    expect(outcome.effect).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// U14-A3 — the commit's fill through the journey reducer's text-set event
// ---------------------------------------------------------------------------

describe("U14-A3: the commit fills the bar through the text-set event", () => {
  /** The history entries the commit indexes into. */
  const entries = HISTORY.map((url) => ({ url, at: 0 }));

  it("historyCommitUrl answers the entry's URL, null out of range", () => {
    expect(historyCommitUrl(entries, 1)).toBe("https://v.douyin.com/b/");
    expect(historyCommitUrl(entries, -1)).toBeNull();
    expect(historyCommitUrl(entries, entries.length)).toBeNull();
  });

  it("the commit's URL rides the journey reducer's own text-set path", () => {
    // The page's commit wiring dispatches text-set with the commit's URL;
    // the reducer's controlled input (and nothing else) is what changes.
    const journey: JourneyState = initialJourneyState(freshInstallOptions());
    const url = historyCommitUrl(entries, 2);
    expect(url).toBe("https://v.douyin.com/c/");
    const next = journeyReducer(journey, { type: "text-set", text: url as string });
    expect(next.input).toBe("https://v.douyin.com/c/");
  });
});
