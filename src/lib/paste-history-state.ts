/**
 * The smart bar's paste-history dropdown state machine (T U.14,
 * UX-R1-08, IA §3): the open-condition table and the keyboard-navigation
 * table the library page's bar renders from. Extracted on purpose (the
 * repo's state-machine / thin-wiring split): the dropdown's semantics
 * are pure functions of the state, so the IA §3 scenarios run headless
 * in vitest while the page stays an event-wiring shell.
 *
 * The open rule (IA §3 "the focused empty bar expands its paste
 * history"): the dropdown renders only while the bar **holds focus**,
 * its text is **empty**, and history is **non-empty** — typing is the
 * paste journey, never filtering (a non-empty bar never expands, a
 * zero-history bar never has anything to expand), and a cleared bar
 * re-expands while focus holds. Focus lost closes; Escape dismisses
 * until the next focus or text change.
 *
 * The keyboard table is the AppCombobox primitive's own
 * (`lib/combobox-state`) — the dropdown is the same
 * focus-expanded-and-keyboard-navigated list shape (T U.13, UX-R1-11),
 * only sourced from the history instead of a filterable option set:
 * ArrowDown/ArrowUp move the active entry cyclically (wrap at both
 * ends), Home/End jump to the first/last entry, Enter commits the
 * active entry (or closes when none is active), Escape closes. A
 * closed menu ignores every key — the input's native keys (the
 * journey's own Enter included) stay the page's. Deliberately NOT the
 * AppCombobox primitive itself: the smart bar's input is the journey's
 * controlled input (typing must never become a filter query), so only
 * the keyboard table is shared, not the component.
 */

import { comboboxKeyDown, type ComboboxKeyEffect } from "@/lib/combobox-state";

/** The dropdown's open/active state (the bar's focus is mirrored — the open gate's first arm). */
export interface PasteHistoryMenuState {
  /** Whether the bar's input currently holds focus. */
  focused: boolean;
  /** Whether the dropdown listbox renders. */
  open: boolean;
  /** The active entry's index within the history list; `-1` when none
   * is active (no `aria-activedescendant`). */
  activeIndex: number;
}

/** The closed initial state (nothing focused, nothing open). */
export function initialPasteHistoryMenuState(): PasteHistoryMenuState {
  return { focused: false, open: false, activeIndex: -1 };
}

/**
 * The open projection for the empty bar (`input` is the bar's live
 * text, `historyCount` the recorded history's length): focus gained
 * expands the dropdown only for an empty bar with recorded history —
 * a fresh focus recomputes the whole state (no active entry yet).
 */
export function historyFocused(input: string, historyCount: number): PasteHistoryMenuState {
  return { focused: true, open: input === "" && historyCount > 0, activeIndex: -1 };
}

/** The close projection: focus lost always closes (no floating dropdown). */
export function historyBlurred(): PasteHistoryMenuState {
  return { focused: false, open: false, activeIndex: -1 };
}

/**
 * The bar's text changed (the page mirrors every `text-set` writer —
 * typing, the reducer's own collapses, a committed history URL): an
 * empty bar re-expands while focus holds, any text closes — typing is
 * the paste journey, never filtering.
 */
export function historyInputSet(
  state: PasteHistoryMenuState,
  input: string,
  historyCount: number,
): PasteHistoryMenuState {
  return {
    focused: state.focused,
    open: state.focused && input === "" && historyCount > 0,
    activeIndex: -1,
  };
}

/** The Escape projection: dismissed until the next focus or text change. */
export function historyDismissed(state: PasteHistoryMenuState): PasteHistoryMenuState {
  return { focused: state.focused, open: false, activeIndex: -1 };
}

/** The pointer hovered an entry: the active highlight follows (selection-follows-focus). */
export function historyActiveSet(
  state: PasteHistoryMenuState,
  index: number,
): PasteHistoryMenuState {
  return { ...state, activeIndex: index };
}

/** What a key press asks the wiring to do beyond the state move — the AppCombobox table's own shape. */
export type PasteHistoryKeyEffect = ComboboxKeyEffect;

/** One key press's full outcome: the next state plus its effect. */
export interface PasteHistoryKeyOutcome {
  state: PasteHistoryMenuState;
  effect: PasteHistoryKeyEffect;
}

/**
 * The keyboard-navigation table for the open dropdown (the AppCombobox
 * table over the history list): arrows cycle the active entry (wrap at
 * both ends), Home/End jump to the ends, Enter commits the active
 * entry (or closes when none is active), Escape closes. A closed menu
 * ignores every key — the outcome returns the same state reference
 * with no effect, so the wiring leaves the key to its native input
 * behavior (the journey's Enter handler included). Typing keys on an
 * open menu are likewise unconsumed: the native text edit lands, and
 * the resulting text change closes the menu through
 * [`historyInputSet`].
 */
export function historyKeyDown(
  state: PasteHistoryMenuState,
  key: string,
  historyCount: number,
): PasteHistoryKeyOutcome {
  if (!state.open) return { state, effect: null };
  const { state: next, effect } = comboboxKeyDown(
    { open: true, query: "", activeIndex: state.activeIndex },
    key,
    historyCount,
  );
  if (effect === null && next.open && next.activeIndex === state.activeIndex) {
    // An unconsumed key (typing, or a Home/End that moves nothing): the
    // original reference survives so the wiring does not consume it.
    return { state, effect: null };
  }
  return { state: { focused: state.focused, open: next.open, activeIndex: next.activeIndex }, effect };
}

/**
 * The URL a commit of `index` fills the bar with — `null` when the
 * index is out of range (the wiring drops the pick). The page pipes
 * the answer through the journey reducer's own `text-set` event, so
 * the fill rides the existing controlled-input path (the follow-up
 * Enter previews it, per IA §3's paste-then-Enter re-paste journey).
 */
export function historyCommitUrl(
  history: readonly { url: string }[],
  index: number,
): string | null {
  return history[index]?.url ?? null;
}
