import type * as React from "react";

import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the only badge surface pages may
// use. A badge is a small labeled status chip (the type badge); the palette
// stays on the design tokens (secondary/muted/destructive), never raw
// colors. There is no shadcn badge base in this repo's primitive set —
// this primitive is built directly on the token classes, like the
// base layer's own components.

/** Semantic badge tone. */
export type AppBadgeTone = "default" | "muted" | "danger";

const TONE_CLASSES: Record<AppBadgeTone, string> = {
  default: "bg-secondary text-secondary-foreground",
  muted: "bg-muted text-muted-foreground",
  danger: "bg-destructive/10 text-destructive",
};

export interface AppBadgeProps extends Omit<React.ComponentProps<"span">, "children"> {
  /** Visual tone; "default" by default. */
  tone?: AppBadgeTone;
  /** The badge's label (plain text; i18n at the call site). */
  children: React.ReactNode;
}

/** The one badge primitive: a small status chip. */
export function AppBadge({ tone = "default", className, ...props }: AppBadgeProps) {
  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center rounded-md px-1.5 py-0.5 text-xs font-medium whitespace-nowrap",
        TONE_CLASSES[tone],
        className,
      )}
      {...props}
    />
  );
}
