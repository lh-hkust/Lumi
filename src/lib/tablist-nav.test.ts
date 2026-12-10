import { describe, expect, it } from "vitest";

import { tablistNextIndex } from "@/lib/tablist-nav";

// The U13-A3 keyboard-table suite (T U.13, UX-R1-15a): the tablist's
// roving navigation, driven headless through the pure core (the
// component scenarios beside the component; these pin the transitions
// the tablist's keydown wiring applies — automatic activation, refused
// tabs never in the order, so the machine only ever sees enabled
// indices).

/** A three-enabled-tab fixture: the J2 author card's own shape. */
const COUNT = 3;

describe("U13-A3: tablistNextIndex — the tabs' roving keyboard table", () => {
  it("ArrowRight/ArrowDown move to the next tab and wrap at the end", () => {
    expect(tablistNextIndex("ArrowRight", 0, COUNT)).toBe(1);
    expect(tablistNextIndex("ArrowDown", 1, COUNT)).toBe(2);
    // The wrap: the last tab's next is the first (the APG example's own behavior).
    expect(tablistNextIndex("ArrowRight", 2, COUNT)).toBe(0);
  });

  it("ArrowLeft/ArrowUp move to the previous tab and wrap at the start", () => {
    expect(tablistNextIndex("ArrowLeft", 2, COUNT)).toBe(1);
    expect(tablistNextIndex("ArrowUp", 1, COUNT)).toBe(0);
    // The wrap: the first tab's previous is the last.
    expect(tablistNextIndex("ArrowLeft", 0, COUNT)).toBe(2);
  });

  it("Home and End jump to the first and last tab", () => {
    expect(tablistNextIndex("Home", 1, COUNT)).toBe(0);
    expect(tablistNextIndex("End", 1, COUNT)).toBe(2);
  });

  it("an unselected tablist (-1) lands on the first tab forward, the last backward", () => {
    expect(tablistNextIndex("ArrowRight", -1, COUNT)).toBe(0);
    expect(tablistNextIndex("ArrowDown", -1, COUNT)).toBe(0);
    expect(tablistNextIndex("ArrowLeft", -1, COUNT)).toBe(2);
    expect(tablistNextIndex("ArrowUp", -1, COUNT)).toBe(2);
    // Home/End are index-anchored either way.
    expect(tablistNextIndex("Home", -1, COUNT)).toBe(0);
    expect(tablistNextIndex("End", -1, COUNT)).toBe(2);
  });

  it("any other key is not a tablist move (the native behavior stands)", () => {
    for (const key of ["Enter", " ", "Tab", "a", "Escape", "ArrowNeither"]) {
      expect(tablistNextIndex(key, 1, COUNT)).toBeNull();
    }
  });

  it("an empty enabled order never moves (all tabs refused)", () => {
    for (const key of ["ArrowRight", "ArrowLeft", "Home", "End"]) {
      expect(tablistNextIndex(key, -1, 0)).toBeNull();
    }
  });
});
