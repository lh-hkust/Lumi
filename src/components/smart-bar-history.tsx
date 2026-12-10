import { cn } from "@/lib/utils";
import type { PasteHistoryEntry } from "@/lib/acquisition";

// The smart bar's history dropdown (T U.14 / UX-R1-08, IA §3): the
// presentational `role="listbox"` that hangs under the bar's input
// while the pure machine (`lib/paste-history-state`) says it is open.
// The page owns the machine (focus/blur/text/keys) and the history
// data; this component renders the entries and reports picks.
//
// Deliberately NOT the AppCombobox primitive (T U.13): the smart bar's
// input is the journey's own controlled input — typing is the paste
// journey, never a filter query — so only the keyboard table is shared
// (through `lib/paste-history-state` over `lib/combobox-state`), while
// the rendering is this minimal list. The visual language (the
// popover surface, the option rows, the active highlight) mirrors the
// AppCombobox listbox on purpose: the two dropdowns read as one
// pattern.

export interface SmartBarHistoryProps {
  /** The recorded history, newest first (the listbox's rows). */
  history: readonly PasteHistoryEntry[];
  /** The active entry's index — the keyboard/hover highlight (the input's `aria-activedescendant` target). */
  activeIndex: number;
  /** The listbox's id (the input's `aria-controls` and the option ids' prefix). */
  listboxId: string;
  /** The listbox's accessible label (an i18n translation at the call site). */
  ariaLabel: string;
  /** An entry was picked (keyboard Enter or mouse) — its index within `history`. */
  onCommit: (index: number) => void;
  /** The pointer hovered an entry — the active highlight follows (selection-follows-focus). */
  onActiveChange: (index: number) => void;
}

/** The smart bar's history dropdown list (renders only while the machine's state is open). */
export function SmartBarHistory({
  history,
  activeIndex,
  listboxId,
  ariaLabel,
  onCommit,
  onActiveChange,
}: SmartBarHistoryProps) {
  return (
    <ul
      role="listbox"
      id={listboxId}
      aria-label={ariaLabel}
      data-smart-bar-history="true"
      className="bg-popover text-popover-foreground shadow-elevation-2 absolute z-50 mt-1 max-h-60 w-full overflow-auto rounded-md border p-1"
    >
      {history.map((entry, index) => (
        <li
          key={entry.url}
          id={`${listboxId}-opt-${index}`}
          role="option"
          aria-selected={index === activeIndex}
          data-smart-bar-history-url={entry.url}
          className={cn(
            "cursor-pointer truncate rounded-sm px-2 py-1 text-sm",
            index === activeIndex && "bg-accent text-accent-foreground",
          )}
          // onMouseDown (not onClick): the pick must land before the
          // input's blur — and preventDefault keeps the bar's focus, so
          // the re-paste keeps the paste-then-Enter journey (the user's
          // next Enter previews it).
          onMouseDown={(event) => {
            event.preventDefault();
            onCommit(index);
          }}
          onMouseEnter={() => onActiveChange(index)}
        >
          {entry.url}
        </li>
      ))}
    </ul>
  );
}
