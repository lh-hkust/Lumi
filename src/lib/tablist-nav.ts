/**
 * The tablist's keyboard-navigation table (T U.13, UX-R1-15a): the pure
 * core behind a `role="tablist"` whose `role="tab"` buttons move focus
 * and selection with the arrow keys. Extracted on purpose (the repo's
 * state-machine / thin-wiring split): the transitions are pure
 * functions of the current index, so the fixture scenarios run
 * headless in vitest while the component stays a wiring shell.
 *
 * The contract (the ARIA APG tabs pattern): ArrowRight/ArrowDown move
 * to the next tab and ArrowLeft/ArrowUp to the previous, **wrapping at
 * both ends** (the APG example's own behavior); Home/End jump to the
 * first/last tab. The caller (the tablist's keydown wiring) applies
 * the outcome — selection (automatic activation: the arrow both moves
 * focus and selects) and the DOM focus move — against its own enabled
 * tab list; a disabled tab never enters the roving order, so the
 * machine only ever sees the enabled indices.
 */

/**
 * The index the given key moves the roving focus to, within a list of
 * `count` enabled tabs — or `null` when the key is not a tablist
 * navigation key (the caller lets the native behavior through).
 *
 * `currentIndex` is the roving tabindex's current slot: the selected
 * tab's index, or `-1` when nothing is selected (a fresh tablist
 * before any selection) — the first ArrowRight/ArrowDown then lands
 * on the first tab, the first ArrowLeft/ArrowUp on the last.
 */
export function tablistNextIndex(key: string, currentIndex: number, count: number): number | null {
  if (count <= 0) return null;
  switch (key) {
    case "ArrowRight":
    case "ArrowDown":
      return currentIndex < 0 ? 0 : (currentIndex + 1) % count;
    case "ArrowLeft":
    case "ArrowUp":
      return currentIndex < 0 ? count - 1 : (currentIndex - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}
