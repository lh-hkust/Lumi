/**
 * The searchable combobox's pure state machine (T U.13, UX-R1-11): the
 * filter projection and the keyboard-navigation table the AppCombobox
 * primitive renders from. Extracted on purpose (the repo's
 * state-machine / thin-wiring split): the key semantics are pure
 * functions of the state, so the fixture scenarios run headless in
 * vitest while the component stays a rendering-and-wiring shell.
 *
 * The keyboard contract (the ARIA APG combobox pattern, the task's
 * caliber): typing filters; ArrowDown/ArrowUp move the active option
 * cyclically (wrap at both ends — the first option follows the last);
 * Enter commits the active option (or closes when none is active);
 * Escape closes without committing; Home/End jump to the first/last
 * option. The wiring (the component) applies the DOM focus and reads
 * the commit's index against its filtered list — this module owns no
 * DOM and no clock.
 */

/** One selectable choice (the AppSelect option shape, defined here so
 * the lib layer never imports from components — the components import
 * lib, never the other way around). */
export interface ComboboxOption {
  /** The value written to the controlled combobox. */
  value: string;
  /** The user-visible label (an i18n translation at the call site). */
  label: string;
}

/** The combobox's open/query/active triple. */
export interface ComboboxState {
  /** Whether the listbox popup renders. */
  open: boolean;
  /** The filter query (the input's live text while open). */
  query: string;
  /** The active option's index within the filtered list; `-1` when
   * none is active (no `aria-activedescendant`). */
  activeIndex: number;
}

/** The closed initial state. */
export function initialComboboxState(): ComboboxState {
  return { open: false, query: "", activeIndex: -1 };
}

/**
 * The open projection: `query` starts empty (the search placeholder —
 * the classic filter-dropdown caliber: the selected label rides the
 * input only while closed) and `activeIndex` is the caller's choice —
 * conventionally the selected value's index within the filtered list
 * ([`comboboxSelectedIndex`]), or `-1` when nothing is selected.
 */
export function comboboxOpened(activeIndex: number): ComboboxState {
  return { open: true, query: "", activeIndex };
}

/** The closed projection: the query and the active option both reset. */
export function comboboxClosed(): ComboboxState {
  return { open: false, query: "", activeIndex: -1 };
}

/**
 * The selected value's index within `options`, `-1` when absent — the
 * conventional `activeIndex` for [`comboboxOpened`].
 */
export function comboboxSelectedIndex(options: readonly ComboboxOption[], value: string): number {
  return options.findIndex((option) => option.value === value);
}

/**
 * The filter projection: options whose label contains the query,
 * case-insensitively, order preserved (the "all" sentinel and the
 * facets order arrive as given — this function never re-sorts).
 */
export function filterComboboxOptions(
  options: readonly ComboboxOption[],
  query: string,
): ComboboxOption[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...options];
  return options.filter((option) => option.label.toLowerCase().includes(needle));
}

/**
 * The query-change projection: the active option resets to the first
 * match (`0`), or none (`-1`) when the filter empties the list — so
 * type-then-Enter commits the first match without an arrow step.
 */
export function comboboxQueryChanged(query: string, filteredCount: number): ComboboxState {
  return { open: true, query, activeIndex: filteredCount > 0 ? 0 : -1 };
}

/** What a key press asks the wiring to do beyond the state move. */
export type ComboboxKeyEffect =
  /** Commit the filtered list's option at `index` (the wiring reads
   * the option against its own filtered list and fires onChange). */
  | { type: "commit"; index: number }
  /** Close without committing (the value stays). */
  | { type: "close" }
  /** Nothing (the state move, if any, is the whole outcome). */
  | null;

/** One key press's full outcome: the next state plus its effect. */
export interface ComboboxKeyOutcome {
  state: ComboboxState;
  effect: ComboboxKeyEffect;
}

/**
 * The keyboard-navigation table (the task's caliber: filter + up/down
 * with cycling + Enter commits + Escape closes). `filteredCount` is
 * the current filtered list's length — the machine never sees the
 * options themselves, only their count.
 *
 * - ArrowDown / ArrowUp open a closed box on the first / last option
 *   respectively; on an open box they move the active option
 *   **cyclically** (the last option wraps to the first and back).
 * - Home / End move to the first / last option of an open box (a
 *   closed box ignores them — opening is the arrows' job).
 * - Enter commits the active option (`commit`), or closes the box
 *   when no option is active; a closed box ignores it (the input's
 *   native form semantics stay the page's).
 * - Escape closes the box, reverting the query (the value unchanged).
 */
export function comboboxKeyDown(
  state: ComboboxState,
  key: string,
  filteredCount: number,
): ComboboxKeyOutcome {
  const cycle = (index: number, delta: number): number => {
    if (filteredCount <= 0) return -1;
    if (index < 0) return delta > 0 ? 0 : filteredCount - 1;
    return (index + delta + filteredCount) % filteredCount;
  };
  switch (key) {
    case "ArrowDown":
      if (!state.open) {
        return {
          state: { ...state, open: true, activeIndex: filteredCount > 0 ? 0 : -1 },
          effect: null,
        };
      }
      return { state: { ...state, activeIndex: cycle(state.activeIndex, 1) }, effect: null };
    case "ArrowUp":
      if (!state.open) {
        return {
          state: { ...state, open: true, activeIndex: filteredCount > 0 ? filteredCount - 1 : -1 },
          effect: null,
        };
      }
      return { state: { ...state, activeIndex: cycle(state.activeIndex, -1) }, effect: null };
    case "Home":
      if (!state.open) return { state, effect: null };
      return { state: { ...state, activeIndex: filteredCount > 0 ? 0 : -1 }, effect: null };
    case "End":
      if (!state.open) return { state, effect: null };
      return {
        state: { ...state, activeIndex: filteredCount > 0 ? filteredCount - 1 : -1 },
        effect: null,
      };
    case "Enter":
      if (!state.open) return { state, effect: null };
      if (state.activeIndex >= 0) {
        return {
          state: { open: false, query: "", activeIndex: -1 },
          effect: { type: "commit", index: state.activeIndex },
        };
      }
      return { state: { open: false, query: "", activeIndex: -1 }, effect: { type: "close" } };
    case "Escape":
      if (!state.open) return { state, effect: null };
      return { state: { open: false, query: "", activeIndex: -1 }, effect: null };
    default:
      return { state, effect: null };
  }
}
