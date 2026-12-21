import { useEffect } from "react";

import { AppButton } from "@/components/app/app-button";
import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the only toast surface pages may
// use. A toast is a non-modal, auto-expiring corner card with optional
// actions (the completion notice's channel — "inline before toast, toast
// before dialog" is the escalation ladder the toast sits on; J1 step 3's
// collected · open folder / view details rides on it).
//
// No shadcn toast base exists in this repo's primitive set (sonner was
// weighed and declined: one more dependency for a card the design
// system can express on its own tokens) — this primitive is built
// directly on the token classes, like the other bases in this layer.

/** One toast's content: a message plus optional actions. */
export interface AppToastAction {
  /** The action's label (an i18n translation at the call site). */
  label: string;
  /** What clicking the action does. */
  onClick: () => void;
}

export interface AppToastProps {
  /** The toast's message. */
  message: string;
  /** Optional actions, rendered in order (max 2 in practice). */
  actions?: readonly AppToastAction[];
  /** The visual intent; "default" by default. */
  tone?: "default" | "danger";
  /** Seconds until the toast auto-dismisses; `0` keeps it until dismissed. */
  autoDismissSeconds?: number;
  /** Fired when the toast's X (or the auto-dismiss timer) closes it. */
  onDismiss: () => void;
  /** Extra classes on the card. */
  className?: string;
}

/** The one toast primitive: a corner card with actions, never a modal. */
export function AppToast({
  message,
  actions,
  tone = "default",
  autoDismissSeconds = 8,
  onDismiss,
  className,
}: AppToastProps) {
  // The auto-dismiss timer (re-armed when the toast mounts; the dismiss
  // identity is the parent's stable callback or an inline arrow — either
  // way the timer simply re-arms within the same mount).
  useEffect(() => {
    if (autoDismissSeconds <= 0) return;
    const timer = window.setTimeout(onDismiss, autoDismissSeconds * 1000);
    return () => window.clearTimeout(timer);
  }, [autoDismissSeconds, onDismiss]);

  return (
    <div
      role="status"
      className={cn(
        "bg-card text-card-foreground shadow-elevation-2 pointer-events-auto flex w-80 max-w-full items-start gap-3 rounded-lg border p-3.5",
        className,
      )}
    >
      <p className={cn("flex-1 text-sm leading-snug", tone === "danger" && "text-destructive")}>
        {message}
      </p>
      {actions && actions.length > 0 ? (
        <div className="flex shrink-0 flex-col gap-1.5">
          {actions.map((action) => (
            <ToastActionButton key={action.label} action={action} />
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** One toast action: a link-styled button sized for the card (and, on
 * a touch-first pointer, floored at the hit-target token — index.css's
 * coarse-pointer rule; T 6.1). */
function ToastActionButton({ action }: { action: AppToastAction }) {
  return (
    <AppButton
      variant="link"
      size="sm"
      className="touch-action-button h-auto px-0 py-0 text-xs"
      onClick={action.onClick}
    >
      {action.label}
    </AppButton>
  );
}
