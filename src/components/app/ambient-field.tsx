import { useSyncExternalStore, type CSSProperties } from "react";

import { firstCoverTone, subscribeCoverTones } from "@/components/app/cover-tone";

/**
 * Night's ambient color field (M6 T6.5 A2, PB-8): the cinema atmosphere
 * behind the content card. Pure CSS radial color stops (the .ambient-field
 * rule in index.css) — zero backdrop-filter, zero continuous animation.
 * The first sampled cover tone tints the leading stop; until a cover is
 * sampled the theme's own chart palette carries the mood. The component
 * re-renders only when that first tone lands (a once-per-session event).
 */
export function AmbientField() {
  const tone = useSyncExternalStore(subscribeCoverTones, firstCoverTone, () => null);
  return (
    <div
      aria-hidden="true"
      className="ambient-field"
      data-ambient-tone={tone ?? undefined}
      style={tone === null ? undefined : ({ "--ambient-tone": tone } as CSSProperties)}
    />
  );
}