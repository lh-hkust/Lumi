import type * as React from "react";

import { Textarea } from "@/components/ui/textarea";

// Adapter layer (design-principles.md): the only multiline text-field
// surface pages may use. The semantic error state drives the shadcn
// aria-invalid styling (mirroring AppInput's contract).
export interface AppTextareaProps extends React.ComponentProps<"textarea"> {
  /**
   * Semantic validation state: renders the destructive error ring/border.
   * Equivalent to passing aria-invalid, but named for intent.
   */
  invalid?: boolean;
}

export function AppTextarea({ invalid, ...props }: AppTextareaProps) {
  return <Textarea aria-invalid={invalid || undefined} {...props} />;
}
