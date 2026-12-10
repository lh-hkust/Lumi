import { describe, expect, it } from "vitest";

import {
  comboboxClosed,
  comboboxKeyDown,
  comboboxOpened,
  comboboxQueryChanged,
  comboboxSelectedIndex,
  filterComboboxOptions,
  initialComboboxState,
  type ComboboxOption,
} from "@/lib/combobox-state";

// The U13-A2 state-machine suite (T U.13, UX-R1-11): the searchable
// combobox's filter projection and keyboard-navigation table, driven
// headless through the pure core (the repo's state-machine /
// thin-wiring split — the component scenarios live beside the
// component; these pin the transitions the wiring merely applies).

/** Three fixture options + the sentinel "all" (the toolbar's shape). */
const OPTIONS: ComboboxOption[] = [
  { value: "all", label: "All authors" },
  { value: "a1", label: "Alice" },
  { value: "a2", label: "Bob" },
  { value: "a3", label: "Carol" },
];

/** An opened box with the given active index (the common starting point). */
function opened(activeIndex = -1): ReturnType<typeof comboboxOpened> {
  return comboboxOpened(activeIndex);
}

describe("U13-A2: filterComboboxOptions — the input filter", () => {
  it("an empty or blank query keeps the full set, order preserved", () => {
    expect(filterComboboxOptions(OPTIONS, "")).toEqual(OPTIONS);
    expect(filterComboboxOptions(OPTIONS, "   ")).toEqual(OPTIONS);
  });

  it("a query filters by label substring, case-insensitively", () => {
    expect(filterComboboxOptions(OPTIONS, "ali")).toEqual([{ value: "a1", label: "Alice" }]);
    expect(filterComboboxOptions(OPTIONS, "BOB")).toEqual([{ value: "a2", label: "Bob" }]);
  });

  it("a no-match query empties the list (the empty-filter row's condition)", () => {
    expect(filterComboboxOptions(OPTIONS, "zzz")).toEqual([]);
  });

  it("the query change resets the active option to the first match", () => {
    expect(comboboxQueryChanged("ali", 1)).toEqual({
      open: true,
      query: "ali",
      activeIndex: 0,
    });
    // A query that empties the list leaves no active option.
    expect(comboboxQueryChanged("zzz", 0)).toEqual({
      open: true,
      query: "zzz",
      activeIndex: -1,
    });
  });
});

describe("U13-A2: comboboxKeyDown — the keyboard navigation state machine", () => {
  it("ArrowDown opens a closed box on the first option", () => {
    const { state, effect } = comboboxKeyDown(initialComboboxState(), "ArrowDown", 4);
    expect(state).toEqual({ open: true, query: "", activeIndex: 0 });
    expect(effect).toBeNull();
  });

  it("ArrowUp opens a closed box on the last option", () => {
    const { state, effect } = comboboxKeyDown(initialComboboxState(), "ArrowUp", 4);
    expect(state).toEqual({ open: true, query: "", activeIndex: 3 });
    expect(effect).toBeNull();
  });

  it("the arrows move the active option and cycle at both ends", () => {
    // 0 → 1 → 2 → 3 → 0 (wrap): the cycle the task's caliber names.
    const first = comboboxKeyDown(opened(0), "ArrowDown", 4);
    expect(first.state.activeIndex).toBe(1);
    const wrap = comboboxKeyDown(opened(3), "ArrowDown", 4);
    expect(wrap.state.activeIndex).toBe(0);
    // 2 → 1 → 0 → 3 (wrap the other way); from -1 the first ArrowUp lands on the last.
    expect(comboboxKeyDown(opened(2), "ArrowUp", 4).state.activeIndex).toBe(1);
    expect(comboboxKeyDown(opened(0), "ArrowUp", 4).state.activeIndex).toBe(3);
    expect(comboboxKeyDown(opened(-1), "ArrowUp", 4).state.activeIndex).toBe(3);
    // From -1 the first ArrowDown lands on the first.
    expect(comboboxKeyDown(opened(-1), "ArrowDown", 4).state.activeIndex).toBe(0);
  });

  it("an empty filtered list keeps the arrows inert (no active option exists)", () => {
    for (const key of ["ArrowDown", "ArrowUp"]) {
      const { state } = comboboxKeyDown(opened(-1), key, 0);
      expect(state.open).toBe(true);
      expect(state.activeIndex).toBe(-1);
    }
  });

  it("Home and End jump to the first and last option of an open box", () => {
    expect(comboboxKeyDown(opened(2), "Home", 4).state.activeIndex).toBe(0);
    expect(comboboxKeyDown(opened(2), "End", 4).state.activeIndex).toBe(3);
    expect(comboboxKeyDown(opened(1), "Home", 0).state.activeIndex).toBe(-1);
  });

  it("Home and End leave a closed box closed (opening is the arrows' job)", () => {
    for (const key of ["Home", "End"]) {
      const { state, effect } = comboboxKeyDown(initialComboboxState(), key, 4);
      expect(state).toEqual(initialComboboxState());
      expect(effect).toBeNull();
    }
  });

  it("Enter commits the active option: the box closes and the commit index rides the effect", () => {
    const { state, effect } = comboboxKeyDown(opened(2), "Enter", 4);
    expect(state).toEqual({ open: false, query: "", activeIndex: -1 });
    expect(effect).toEqual({ type: "commit", index: 2 });
  });

  it("Enter with no active option closes without committing", () => {
    const { state, effect } = comboboxKeyDown(opened(-1), "Enter", 4);
    expect(state.open).toBe(false);
    expect(effect).toEqual({ type: "close" });
  });

  it("Enter and Escape leave a closed box untouched (native input semantics stay)", () => {
    for (const key of ["Enter", "Escape"]) {
      const { state, effect } = comboboxKeyDown(initialComboboxState(), key, 4);
      expect(state).toEqual(initialComboboxState());
      expect(effect).toBeNull();
    }
  });

  it("Escape closes an open box, reverting the query (the value stays)", () => {
    const typed = comboboxQueryChanged("ali", 1);
    const { state, effect } = comboboxKeyDown(typed, "Escape", 1);
    expect(state).toEqual({ open: false, query: "", activeIndex: -1 });
    expect(effect).toBeNull();
  });

  it("an unconsumed key is a full no-op (typing keeps its native behavior)", () => {
    const before = opened(1);
    const { state, effect } = comboboxKeyDown(before, "a", 4);
    expect(state).toBe(before); // the very same object — no re-render
    expect(effect).toBeNull();
  });
});

describe("U13-A2: the open/close projections", () => {
  it("comboboxOpened starts an empty query at the caller's active index", () => {
    expect(comboboxOpened(2)).toEqual({
      open: true,
      query: "",
      activeIndex: 2,
    });
  });

  it("comboboxSelectedIndex finds the value's slot, -1 when absent", () => {
    expect(comboboxSelectedIndex(OPTIONS, "a2")).toBe(2);
    expect(comboboxSelectedIndex(OPTIONS, "all")).toBe(0);
    expect(comboboxSelectedIndex(OPTIONS, "missing")).toBe(-1);
  });

  it("comboboxClosed resets the query and the active option", () => {
    expect(comboboxClosed()).toEqual({
      open: false,
      query: "",
      activeIndex: -1,
    });
  });
});
