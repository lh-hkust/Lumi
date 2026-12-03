import type * as React from "react";

import { Button, buttonVariants } from "@/components/ui/button";

// Adapter layer (design-principles.md): App* primitives are the only button
// surface pages may use. Semantic variant/size names are mapped onto shadcn
// here, and nowhere else.

type ShadcnButtonVariant = Exclude<
  React.ComponentProps<typeof Button>["variant"],
  null | undefined
>;
type ShadcnButtonSize = Exclude<React.ComponentProps<typeof Button>["size"], null | undefined>;

const VARIANT_MAP = {
  primary: "default",
  secondary: "secondary",
  danger: "destructive",
  outline: "outline",
  ghost: "ghost",
  link: "link",
} as const satisfies Record<string, ShadcnButtonVariant>;

const SIZE_MAP = {
  sm: "sm",
  md: "default",
  lg: "lg",
  icon: "icon",
} as const satisfies Record<string, ShadcnButtonSize>;

/** Semantic visual intent of an AppButton. */
export type AppButtonVariant = keyof typeof VARIANT_MAP;
/** Semantic control height of an AppButton. */
export type AppButtonSize = keyof typeof SIZE_MAP;

export interface AppButtonProps extends Omit<
  React.ComponentProps<typeof Button>,
  "variant" | "size"
> {
  /** Visual intent; "primary" by default. */
  variant?: AppButtonVariant;
  /** Control height; "md" by default. */
  size?: AppButtonSize;
}

/** The one button primitive: wraps the shadcn base with semantic props. */
export function AppButton({ variant = "primary", size = "md", ...props }: AppButtonProps) {
  return <Button variant={VARIANT_MAP[variant]} size={SIZE_MAP[size]} {...props} />;
}

/**
 * Class helper for elements that must look like a button but cannot be one
 * (e.g. react-router NavLink, whose className is a function). Mirrors
 * shadcn's buttonVariants escape hatch but speaks the semantic App* names.
 * Prefer {@link AppButton} everywhere else.
 */
// eslint-disable-next-line react-refresh/only-export-components -- class helper beside the component, shadcn buttonVariants convention
export function appButtonVariants(
  input: {
    variant?: AppButtonVariant;
    size?: AppButtonSize;
    className?: string;
  } = {},
): string {
  return buttonVariants({
    variant: input.variant === undefined ? undefined : VARIANT_MAP[input.variant],
    size: input.size === undefined ? undefined : SIZE_MAP[input.size],
    className: input.className,
  });
}
