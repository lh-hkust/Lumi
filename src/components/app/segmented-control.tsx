import { AppButton } from "@/components/app/app-button";
import { cn } from "@/lib/utils";

/**
 * A segmented control (M6 T6.3, the approved settings-themes mockup's
 * `.seg` shape): one row of mutually exclusive choices for small fixed
 * option sets — base preset, light/dark, radius/density tiers, motion.
 * Built on AppButton (three-layer rule); each segment is a real button
 * with aria-pressed, so keyboard and screen-reader behavior come free.
 */

export interface SegmentOption {
  value: string;
  label: string;
}

export interface SegmentedControlProps {
  /** The choices, rendered in order. */
  options: readonly SegmentOption[];
  /** The currently selected value. */
  value: string;
  onChange: (value: string) => void;
  /** Accessible name of the group (an i18n translation at the call site). */
  ariaLabel: string;
  disabled?: boolean;
  /** Test/screenshot hook prefix: data-segment={name} on the group. */
  name?: string;
  className?: string;
}

export function SegmentedControl({
  options,
  value,
  onChange,
  ariaLabel,
  disabled,
  name,
  className,
}: SegmentedControlProps) {
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      data-segment={name}
      className={cn(
        "inline-flex overflow-hidden rounded-md border border-border bg-card",
        className,
      )}
    >
      {options.map((option) => {
        const selected = option.value === value;
        return (
          <AppButton
            key={option.value}
            type="button"
            variant="ghost"
            size="sm"
            disabled={disabled}
            aria-pressed={selected}
            data-segment-value={option.value}
            className={cn(
              "rounded-none border-0 text-xs font-normal text-muted-foreground",
              selected && "bg-accent font-semibold text-accent-foreground",
            )}
            onClick={() => onChange(option.value)}
          >
            {option.label}
          </AppButton>
        );
      })}
    </div>
  );
}
