import type * as React from "react";

import { cn } from "@/lib/utils";

// Base layer (design-principles.md): a styled native <select>. No shadcn
// select exists in this repo; the field styling mirrors ui/input.tsx so
// AppSelect sits visually beside AppInput. The native control keeps the
// platform dropdown behavior (keyboard, IME, accessibility) for free —
// pages never use this file directly, only the App* adapter.

export function Select({ className, ...props }: React.ComponentProps<"select">) {
  return (
    <select
      className={cn(
        "h-9 w-full rounded-md border border-input bg-transparent px-3 py-1 text-sm shadow-sm transition-colors",
        "focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-none",
        "disabled:cursor-not-allowed disabled:opacity-50",
        "aria-invalid:border-destructive aria-invalid:ring-destructive/20",
        className,
      )}
      {...props}
    />
  );
}
