import type * as React from "react";

import { Select } from "@/components/ui/select";

// Adapter layer (design-principles.md): the only dropdown surface pages
// may use. Per the modern-controls principle (dropdowns over free-form
// input for fixed option sets), fixed choices must be selects, never text
// inputs. Options are passed as data so pages stay declarative; labels
// come from i18n keys at the call site. The native select keeps platform
// dropdown behavior (keyboard, IME, accessibility) for free; swapping in
// a custom menu later only touches the base in components/ui/select.tsx.

/** One selectable choice. */
export interface AppSelectOption {
  /** The value written to the controlled select. */
  value: string;
  /** The user-visible label (an i18n translation at the call site). */
  label: string;
}

export interface AppSelectProps extends Omit<React.ComponentProps<"select">, "children"> {
  /** The choices; order is rendered as given. */
  options: readonly AppSelectOption[];
  /**
   * Semantic validation state: renders the destructive error ring/border.
   * Equivalent to passing aria-invalid, but named for intent.
   */
  invalid?: boolean;
}

/** The one select primitive: a semantic, options-driven dropdown. */
export function AppSelect({ options, invalid, ...props }: AppSelectProps) {
  return (
    <Select aria-invalid={invalid || undefined} {...props}>
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </Select>
  );
}
