import { useId, useMemo, useState, type KeyboardEvent } from "react";
import type * as React from "react";
import { ChevronDownIcon } from "lucide-react";

import { Input } from "@/components/ui/input";
import {
  comboboxClosed,
  comboboxKeyDown,
  comboboxOpened,
  comboboxQueryChanged,
  comboboxSelectedIndex,
  filterComboboxOptions,
  initialComboboxState,
  type ComboboxOption,
  type ComboboxState,
} from "@/lib/combobox-state";
import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the searchable-combobox surface
// pages may use where a select's option set outgrows direct scanning
// (T U.13, UX-R1-11: the library browser's author facets — the audit's
// unbounded author dropdown). The AppSelect sibling keeps the native
// `<select>` for short fixed sets ("the dropdown over free-form input
// for fixed option sets" principle); the combobox takes over when the
// set is long enough to need filtering — options stay data-driven and
// the labels i18n'd at the call site, exactly like AppSelect.
//
// The keyboard contract and the filter projection live in the pure
// `lib/combobox-state` core (the repo's state-machine / thin-wiring
// split); this file is rendering and wiring only. The ARIA combobox
// pattern (APG): the input is `role="combobox"` with
// `aria-autocomplete="list"`, the popup a `role="listbox"` whose
// options the input addresses through `aria-activedescendant` — DOM
// focus never leaves the input, so keyboard navigation works inside
// the one tab stop.

/** One searchable choice (the AppSelect option shape). */
export type { ComboboxOption } from "@/lib/combobox-state";

export interface AppComboboxProps extends Omit<
  React.ComponentProps<"input">,
  | "value"
  | "defaultValue"
  | "type"
  | "role"
  | "placeholder"
  | "onChange"
  | "onKeyDown"
  | "onFocus"
  | "onBlur"
  | "aria-invalid"
  | "aria-expanded"
  | "aria-controls"
  | "aria-autocomplete"
  | "aria-haspopup"
  | "aria-activedescendant"
> {
  /** The choices; order is rendered as given. */
  options: readonly ComboboxOption[];
  /** The selected value (the controlled selection). */
  value: string;
  /** The selection changed (a commit landed — click, Enter, or blur-free pick). */
  onChange: (value: string) => void;
  /** The filter input's placeholder (an i18n translation at the call site). */
  placeholder?: string;
  /** The empty-filter row's copy — "no matching authors" (an i18n
   * translation at the call site). */
  emptyLabel?: string;
  /**
   * Semantic validation state: renders the destructive error ring/border
   * on the input (the AppSelect/AppInput convention).
   */
  invalid?: boolean;
}

/** The one searchable combobox primitive. */
export function AppCombobox({
  options,
  value,
  onChange,
  placeholder,
  emptyLabel,
  invalid,
  className,
  ...props
}: AppComboboxProps) {
  const [state, setState] = useState<ComboboxState>(initialComboboxState);
  const listboxId = useId();

  const filtered = useMemo(
    () => (state.open ? filterComboboxOptions(options, state.query) : options),
    [state.open, state.query, options],
  );

  const commit = (index: number) => {
    const option = filtered[index];
    if (option) onChange(option.value);
    setState(comboboxClosed());
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const { state: next, effect } = comboboxKeyDown(state, event.key, filtered.length);
    // Any consumed key is default-prevented (the arrows must not move the
    // input's caret — the active option rides aria-activedescendant); an
    // unconsumed key (typing) keeps its native behavior.
    if (next !== state || effect !== null) event.preventDefault();
    if (next !== state) setState(next);
    if (effect !== null && effect.type === "commit") commit(effect.index);
  };

  return (
    <ComboboxField
      state={state}
      filtered={filtered}
      value={value}
      options={options}
      listboxId={listboxId}
      placeholder={placeholder}
      emptyLabel={emptyLabel}
      invalid={invalid}
      className={className}
      inputProps={props}
      // A closed box carries no query, so the open projection's active
      // option is simply the selected value's slot in the full set.
      onOpen={() => setState(comboboxOpened(comboboxSelectedIndex(options, value)))}
      onQuery={(query) =>
        setState(comboboxQueryChanged(query, filterComboboxOptions(options, query).length))
      }
      onKeyDown={handleKeyDown}
      onCommit={commit}
      onClose={() => setState(comboboxClosed())}
    />
  );
}

/**
 * The presentational combobox field (the state-driven render the
 * AppCombobox wiring drives — exported for the component scenarios:
 * the pure machine builds the states, this surface renders them).
 */
export function ComboboxField({
  state,
  options,
  filtered,
  value,
  listboxId,
  placeholder,
  emptyLabel,
  invalid,
  className,
  inputProps,
  onOpen,
  onQuery,
  onKeyDown,
  onCommit,
  onClose,
}: {
  /** The combobox's state (the pure machine's current value). */
  state: ComboboxState;
  /** The full option set (the closed input's label lookup). */
  options: readonly ComboboxOption[];
  /** The state's filtered list (the listbox's rows). */
  filtered: readonly ComboboxOption[];
  /** The selected value (the controlled selection). */
  value: string;
  /** The listbox popup's id (the input's `aria-controls`). */
  listboxId: string;
  /** The filter input's placeholder. */
  placeholder?: string;
  /** The empty-filter row's copy. */
  emptyLabel?: string;
  /** Semantic validation state (the input's `aria-invalid`). */
  invalid?: boolean;
  /** Extra classes on the input. */
  className?: string;
  /** Forwarded verbatim onto the input (aria-label, data-* hooks). */
  inputProps?: Record<string, unknown>;
  /** The input gained focus (open the box). */
  onOpen: () => void;
  /** The filter query changed. */
  onQuery: (query: string) => void;
  /** A key pressed on the input. */
  onKeyDown: (event: KeyboardEvent<HTMLInputElement>) => void;
  /** An option was picked (its index within `filtered`). */
  onCommit: (index: number) => void;
  /** The input lost focus (close without committing the query). */
  onClose: () => void;
}) {
  const selected = options.find((option) => option.value === value) ?? null;
  const display = state.open ? state.query : (selected?.label ?? "");
  return (
    <div className="relative" data-combobox-root="true">
      <Input
        role="combobox"
        aria-expanded={state.open}
        aria-haspopup="listbox"
        aria-controls={state.open ? listboxId : undefined}
        aria-autocomplete="list"
        aria-activedescendant={
          state.open && state.activeIndex >= 0 ? `${listboxId}-opt-${state.activeIndex}` : undefined
        }
        aria-invalid={invalid || undefined}
        spellCheck={false}
        autoComplete="off"
        data-combobox-input="true"
        {...(inputProps as Record<string, unknown>)}
        className={cn("pr-8", className)}
        value={display}
        placeholder={placeholder}
        onFocus={onOpen}
        onChange={(event) => onQuery(event.target.value)}
        onKeyDown={onKeyDown}
        onBlur={onClose}
      />
      {/* The dropdown affordance — decorative only (the input is the trigger). */}
      <ChevronDownIcon
        className="text-muted-foreground pointer-events-none absolute top-1/2 right-2.5 size-3.5 -translate-y-1/2"
        aria-hidden="true"
      />
      {state.open ? (
        <ul
          role="listbox"
          id={listboxId}
          aria-label={(inputProps as { "aria-label"?: string })?.["aria-label"]}
          data-combobox-listbox="true"
          className="bg-popover text-popover-foreground shadow-elevation-2 absolute z-50 mt-1 max-h-60 w-full overflow-auto rounded-md border p-1"
        >
          {filtered.map((option, index) => (
            <li
              key={option.value}
              id={`${listboxId}-opt-${index}`}
              role="option"
              aria-selected={option.value === value}
              data-combobox-option={option.value}
              className={cn(
                "cursor-pointer rounded-sm px-2 py-1 text-sm",
                index === state.activeIndex && "bg-accent text-accent-foreground",
              )}
              // onMouseDown (not onClick): the pick must land before the
              // input's blur closes the box — a click-first wiring races
              // the blur and drops the pick.
              onMouseDown={(event) => {
                event.preventDefault();
                onCommit(index);
              }}
            >
              {option.label}
            </li>
          ))}
          {filtered.length === 0 ? (
            <li className="text-muted-foreground px-2 py-1 text-sm" data-combobox-empty="true">
              {emptyLabel}
            </li>
          ) : null}
        </ul>
      ) : null}
    </div>
  );
}
