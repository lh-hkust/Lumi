import type * as React from "react";

import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the only progress-bar surface
// pages may use — the single-work byte progress (FB 1.1: a determinate
// bar when the total is known; an indeterminate pulse when it is not —
// never a fake percentage). Built directly on the design tokens (there
// is no shadcn progress base in this repo's primitive set).

export interface AppProgressProps extends Omit<React.ComponentProps<"div">, "children"> {
  /** The filled fraction, 0..1; `null` renders the indeterminate pulse. */
  value: number | null;
}

/** The one progress primitive: a determinate bar, or indeterminate. */
export function AppProgress({ value, className, ...props }: AppProgressProps) {
  const clamped = value === null ? null : Math.min(Math.max(value, 0), 1);
  return (
    <div
      role="progressbar"
      aria-valuenow={clamped === null ? undefined : Math.round(clamped * 100)}
      aria-valuemin={0}
      aria-valuemax={100}
      className={cn("bg-secondary relative h-1.5 w-full overflow-hidden rounded-full", className)}
      {...props}
    >
      {clamped === null ? (
        // Indeterminate: the design layer's slow sweep across the track
        // (--animate-app-progress-indeterminate), not a percentage.
        <div className="bg-primary absolute inset-y-0 left-0 w-1/3 animate-app-progress-indeterminate" />
      ) : (
        <div
          className="bg-primary inset-y-0 left-0 rounded-full transition-[width] duration-150 ease-linear"
          style={{ width: `${clamped * 100}%` }}
        />
      )}
    </div>
  );
}
