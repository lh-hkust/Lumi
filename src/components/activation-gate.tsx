import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { KeyRoundIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import {
  getActivationStatus,
  onActivationChanged,
  type ActivationStatus,
  type ActivationView,
} from "@/lib/activation";
import { errorKey, isActivationGateCode } from "@/lib/journey-copy";

/**
 * The activation gate's entry-side pieces (T 4.6 / FR-SH-09, the rework's
 * gating matrix): the shared hook every gated entry reads the gate
 * through, the "needs activation" marker, and the refusal prompt whose
 * copy follows the stable code.
 *
 * The rule set (A5's presentation rules): the entries that need
 * activation carry a "needs activation" marker while activation is not
 * in force; a refused click renders the state's own one-sentence prompt
 * — never activated and expired carry a direct "go activate" action, an
 * unreadable device identifier does not (that path is closed in that
 * state). The marker and the prompts are inline/light — never a modal.
 */

/**
 * Reads the activation status and follows the `activation_changed`
 * event (ACT-04: the expiry monitor announces through it while the app
 * runs). One load on mount + one subscription — every gated surface
 * shares this instead of issuing its own reads.
 */
export function useActivationStatus(): ActivationStatus | null {
  const [status, setStatus] = useState<ActivationStatus | null>(null);

  useEffect(() => {
    let disposed = false;
    void getActivationStatus().then((snapshot) => {
      if (!disposed) setStatus(snapshot);
    });
    // Outside the Tauri shell (the browser dev server, the component
    // tests) the subscription rejects — the surfaces keep their last
    // read instead of crashing.
    const subscription = onActivationChanged((snapshot) => {
      if (!disposed) setStatus(snapshot);
    });
    subscription.catch(() => undefined);
    return () => {
      disposed = true;
      void subscription
        .then((unlisten) => unlisten())
        .catch(() => undefined);
    };
  }, []);

  return status;
}

/** The gate's answer for one snapshot: what the entry surfaces render from. */
export interface ActivationGate {
  /** True when activation is not in force (every state but activated). */
  gated: boolean;
  /** The state itself; `null` while the first read is in flight. */
  view: ActivationView | null;
  /**
   * The prompt's variant: `required` (never activated, another device's
   * record, a wrong-edition or invalid record — the activation entry is
   * the recovery), `expired` (a new code), `fingerprint` (no recovery to
   * point at), or `null` while not gated / still loading.
   */
  prompt: "required" | "expired" | "fingerprint" | null;
}

/** Derives the gate's answer from a snapshot (pure — table-friendly). */
export function activationGateOf(status: ActivationStatus | null): ActivationGate {
  const view = status?.state ?? null;
  if (view === null || view === "activated" || view === "unavailable") {
    return { gated: false, view, prompt: null };
  }
  switch (view) {
    case "expired":
      return { gated: true, view, prompt: "expired" };
    case "fingerprint_unavailable":
      return { gated: true, view, prompt: "fingerprint" };
    default:
      // unactivated, device_mismatch, scope_mismatch, invalid — the
      // activation entry is the recovery for all of them.
      return { gated: true, view, prompt: "required" };
  }
}

/** The gate's answer over the live status — the entries' one hook. */
export function useActivationGate(): ActivationGate {
  return activationGateOf(useActivationStatus());
}

/** The settings route's hash-fragment anchor — the activation entry lives in "about". */
const ACTIVATION_ROUTE = "/settings";

/**
 * The "needs activation" marker (A5): a small inline badge on the
 * entries whose work needs activation — rendered only while the gate is
 * closed, so an activated or standard-edition surface never carries it.
 */
export function NeedsActivationMark({ dataAttr = "activation" }: { dataAttr?: string }) {
  const { t } = useTranslation();
  const gate = useActivationGate();
  if (!gate.gated) return null;
  return (
    <span
      className="text-muted-foreground inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-xs"
      data-needs-activation={dataAttr}
    >
      <KeyRoundIcon className="size-3" aria-hidden="true" />
      {t("activation.needs_activation")}
    </span>
  );
}

/**
 * The "go activate" action — a quiet link to the settings page's
 * activation entry. Rendered only where the activation path is open
 * (never for the unreadable-identifier state, ACT-06).
 */
export function GoActivateAction() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  return (
    <AppButton
      variant="link"
      size="sm"
      className="h-auto px-1 py-0 text-xs"
      data-go-activate="true"
      onClick={() => navigate(ACTIVATION_ROUTE)}
    >
      {t("activation.go_activate")}
    </AppButton>
  );
}

/**
 * The refusal prompt for one stable error code: a gate code renders its
 * own sentence — with the "go activate" action for the never-activated
 * and expired variants — any other code renders the journey copy as
 * before. The entry surfaces keep their own placement and styling.
 */
export function ActivationGatePrompt({
  code,
  children,
}: {
  code: string;
  /** The surface's own surrounding content — rendered after the prompt. */
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  if (!isActivationGateCode(code)) {
    return (
      <>
        {t(errorKey(code))}
        {children}
      </>
    );
  }
  return (
    <>
      {t(errorKey(code))}
      {code !== "activation_gate_fingerprint_unavailable" ? (
        <>
          {" "}
          <GoActivateAction />
        </>
      ) : null}
      {children}
    </>
  );
}

/**
 * The schedules page's non-blocking banner (A6): one line about the
 * paused scheduler, with the "go activate" action where activation is
 * the recovery. Rendered while the gate is closed; nothing while the
 * status is still loading or the read failed (an unknown state is not
 * a claim about activation).
 */
export function SchedulesActivationBanner() {
  const { t } = useTranslation();
  const gate = useActivationGate();
  if (gate.prompt === null) return null;
  return (
    <div
      className="bg-secondary/40 text-muted-foreground flex flex-wrap items-center gap-2 rounded-lg border px-3 py-2 text-sm"
      role="status"
      data-schedules-activation-banner={gate.prompt}
    >
      <span>
        {gate.prompt === "expired"
          ? t("schedules.banner.expired")
          : gate.prompt === "fingerprint"
            ? t("schedules.banner.fingerprint_unavailable")
            : t("schedules.banner.required")}
      </span>
      {gate.prompt !== "fingerprint" ? <GoActivateAction /> : null}
    </div>
  );
}
