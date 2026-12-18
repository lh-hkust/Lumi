import { useId } from "react";
import type * as React from "react";

import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the one in-app brand mark surface.
// T6.4 (M6 visual renaissance): the approved candidate A "firefly jar" monochrome
// mark, inlined verbatim from design/assets/icons/marks/lumi-jar-mark.svg so
// currentColor reaches the shape — never <img src="*.svg"> (design/spec/
// icons.md §4). The full-color gradient master lives in src-tauri/icons/
// (desktop/tray/installer); this primitive is the sidebar face. Wiring into
// app-layout belongs to T6.5 — this file only ships the primitive.

/** Semantic mark size, tracking the surrounding font size (icons.md §4: 1em–1.25em). */
export type BrandLogoSize = "sm" | "md" | "lg";

const SIZE_CLASSES: Record<BrandLogoSize, string> = {
  sm: "size-[1em]",
  md: "size-[1.125em]",
  lg: "size-[1.25em]",
};

export interface BrandLogoProps extends Omit<React.ComponentProps<"svg">, "children"> {
  /** Mark size relative to the surrounding font size; "md" by default. */
  size?: BrandLogoSize;
}

/**
 * The one brand mark primitive: the jar silhouette, currentColor-driven.
 * Decorative by default (aria-hidden); a caller that needs the mark to speak
 * passes role="img" + aria-label (i18n at the call site, T6.5).
 */
export function BrandLogo({ size = "md", className, ...props }: BrandLogoProps) {
  // Multi-instance safety (icons.md §3): a fixed mask id collides when several
  // marks inline into one document, so each instance derives its own id from
  // useId. React's id delimiters are stripped to keep a plain SVG NCName that
  // every browser accepts inside url(#…); the alphanumeric core stays unique.
  const maskId = `ljm-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  return (
    <svg
      viewBox="0 0 128 128"
      aria-hidden="true"
      className={cn("shrink-0 min-w-[1em]", SIZE_CLASSES[size], className)}
      {...props}
    >
      <defs>
        <mask id={maskId}>
          <rect width="128" height="128" fill="black" />
          <rect x="46" y="27" width="36" height="11" rx="4" fill="white" />
          <rect x="50" y="38" width="28" height="8" fill="white" />
          <rect x="40" y="45" width="48" height="56" rx="13" fill="white" />
          <circle cx="56" cy="65" r="5" fill="black" />
          <circle cx="73" cy="79" r="4.5" fill="black" />
          <circle cx="59" cy="89" r="3.5" fill="black" />
        </mask>
      </defs>
      <rect width="128" height="128" fill="currentColor" mask={`url(#${maskId})`} />
    </svg>
  );
}
