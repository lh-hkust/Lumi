import type * as React from "react";

import { Input } from "@/components/ui/input";

// Adapter layer (design-principles.md): the only text-field surface pages
// may use. The semantic error state drives the shadcn aria-invalid styling.

export interface AppInputProps extends React.ComponentProps<"input"> {
  /**
   * Semantic validation state: renders the destructive error ring/border.
   * Equivalent to passing aria-invalid, but named for intent.
   */
  invalid?: boolean;
}

export function AppInput({ invalid, ...props }: AppInputProps) {
  return <Input aria-invalid={invalid || undefined} {...props} />;
}
