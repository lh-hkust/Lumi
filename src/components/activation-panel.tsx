import {
  useCallback,
  useEffect,
  useReducer,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";

import { AppButton } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import {
  activateWithCode,
  getActivationStatus,
  onActivationChanged,
  type ActivationScopeName,
} from "@/lib/activation";
import {
  ACTIVATION_PANEL_ERROR_KEYS,
  ACTIVATION_STATE_KEYS,
  activationReducer,
  canSubmit,
  errorNamesEdition,
  INITIAL_ACTIVATION_PANEL,
  offersForm,
  type ActivationPanelState,
} from "@/lib/activation-state";
import { cn } from "@/lib/utils";

// The settings page's activation entry (T 4.6 / FR-SH-09). It lives in
// the About section — FR-SH-11 fixes the settings page at eight sections,
// so activation is a block inside "about" rather than a ninth one.
//
// The same split as the other settings sections: every value shown comes
// from, and every edit goes through, the pure machine in
// `src/lib/activation-state.ts` (table-tested there) and the typed IPC in
// `src/lib/activation.ts`; this module is the thin shell. The
// presentational `ActivationPanelView` takes the whole state as props so
// the tests render each state — unactivated, activated, and the hostile
// ones (a refused code, an unavailable status) — directly.

/** The copy button's transient outcome. */
export type CopyStatus = "idle" | "copied" | "failed";

export interface ActivationPanelViewProps {
  state: ActivationPanelState;
  onDraft: (value: string) => void;
  onSubmit: () => void;
  copyStatus: CopyStatus;
  onCopy: () => void;
}

/** A labelled field with its hint and control (the shared settings layout). */
function Field({
  labelFor,
  label,
  hint,
  children,
}: {
  labelFor?: string;
  label: string;
  hint?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={labelFor} className="text-sm font-medium">
        {label}
      </label>
      {hint !== undefined && <p className="text-xs text-muted-foreground">{hint}</p>}
      {children}
    </div>
  );
}

/** Formats a Unix-seconds timestamp in the UI's language; `null` for a missing value. */
function formatTimestamp(seconds: number | null, language: string): string | null {
  if (seconds === null) return null;
  return new Date(seconds * 1000).toLocaleString(language, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

/** The activation scope names → locale keys (the edition the copy names). */
const SCOPE_KEYS = {
  preview: "settings.about.build_scope.preview",
  beta: "settings.about.build_scope.beta",
  stable: "settings.about.build_scope.stable",
} as const;

/** The literal locale key of one scope name (the typed `t()` takes literals). */
function scopeKeyOf(scope: ActivationScopeName): (typeof SCOPE_KEYS)[ActivationScopeName] {
  return SCOPE_KEYS[scope];
}

/** The activation block's rendered contract (presentational — the tests render it directly). */
export function ActivationPanelView({
  state,
  onDraft,
  onSubmit,
  copyStatus,
  onCopy,
}: ActivationPanelViewProps) {
  const { t, i18n } = useTranslation();
  const status = state.status;
  // `null` while the first read is in flight; afterwards one of the
  // activation views.
  const view = status === null ? null : status.state;
  const deviceCode = status?.deviceCode ?? null;
  // The activated snapshot, narrowed for the details block below.
  const activated = view === "activated" ? status : null;

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    onSubmit();
  };

  return (
    <div data-settings-activation={view ?? "loading"} className="flex flex-col gap-4 border-t pt-4">
      <h3 className="text-sm font-semibold">{t("settings.activation.title")}</h3>
      <p className="text-xs text-muted-foreground">{t("settings.activation.description")}</p>

      <p
        role="status"
        data-settings-activation-state={view ?? "loading"}
        className={cn(
          "text-sm",
          view === "activated" && "text-foreground",
          (view === "expired" ||
            view === "device_mismatch" ||
            view === "scope_mismatch" ||
            view === "invalid" ||
            view === "fingerprint_unavailable" ||
            view === "unavailable") &&
            "text-destructive",
        )}
      >
        {view === null ? t("settings.activation.loading") : t(ACTIVATION_STATE_KEYS[view])}
      </p>
      {state.justActivated && view === "activated" && (
        <p role="status" className="text-xs text-muted-foreground">
          {t("settings.activation.done")}
        </p>
      )}

      {activated !== null && (
        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-6 gap-y-2 text-sm">
          <dt className="text-muted-foreground">{t("settings.activation.activated_at")}</dt>
          <dd data-settings-activation-field="activated-at">
            {formatTimestamp(activated.activatedAt, i18n.language) ??
              t("settings.about.version_unknown")}
          </dd>
          <dt className="text-muted-foreground">{t("settings.activation.expires_at")}</dt>
          <dd data-settings-activation-field="expires-at">
            {activated.expiresAt === null
              ? t("settings.activation.no_expiry")
              : (formatTimestamp(activated.expiresAt, i18n.language) ??
                t("settings.about.version_unknown"))}
          </dd>
          <dt className="text-muted-foreground">{t("settings.activation.code_scope")}</dt>
          <dd data-settings-activation-field="code-scope">
            {activated.codeScope !== null
              ? t(scopeKeyOf(activated.codeScope))
              : t("settings.about.version_unknown")}
          </dd>
        </dl>
      )}

      {deviceCode !== null && (
        <Field
          labelFor="settings-activation-device-code"
          label={t("settings.activation.device_code")}
          hint={t("settings.activation.device_code_hint")}
        >
          <div className="flex items-center gap-3">
            <AppInput
              id="settings-activation-device-code"
              className="font-mono text-xs"
              readOnly
              value={deviceCode}
            />
            <AppButton size="sm" variant="outline" onClick={onCopy}>
              {t("settings.activation.copy")}
            </AppButton>
          </div>
          {copyStatus === "copied" && (
            <p role="status" className="text-xs text-muted-foreground">
              {t("settings.activation.copied")}
            </p>
          )}
          {copyStatus === "failed" && (
            <p role="status" className="text-xs text-muted-foreground">
              {t("settings.activation.copy_failed")}
            </p>
          )}
        </Field>
      )}

      {offersForm(state) && (
        <form className="flex flex-col gap-1.5" onSubmit={handleSubmit}>
          <Field
            labelFor="settings-activation-code"
            label={t("settings.activation.code_label")}
            hint={t("settings.activation.code_hint")}
          >
            <div className="flex items-center gap-3">
              <AppInput
                id="settings-activation-code"
                className="w-72 font-mono text-xs"
                autoComplete="off"
                spellCheck={false}
                placeholder={t("settings.activation.code_placeholder")}
                value={state.draft}
                disabled={state.busy}
                invalid={state.error !== null}
                onChange={(event) => onDraft(event.target.value)}
              />
              <AppButton type="submit" disabled={!canSubmit(state)}>
                {state.busy
                  ? t("settings.activation.activating")
                  : t("settings.activation.activate")}
              </AppButton>
            </div>
          </Field>
          {state.error !== null && (
            <p
              role="alert"
              data-settings-activation-error={state.error}
              className="text-xs text-destructive"
            >
              {errorNamesEdition(state.error) && state.errorScope !== null
                ? t(ACTIVATION_PANEL_ERROR_KEYS[state.error], {
                    edition: t(scopeKeyOf(state.errorScope)),
                  })
                : t(ACTIVATION_PANEL_ERROR_KEYS[state.error])}
            </p>
          )}
        </form>
      )}
    </div>
  );
}

/** The live activation block: the status read on mount, every edit applied through the typed IPC. */
export function ActivationPanel() {
  const [state, dispatch] = useReducer(activationReducer, INITIAL_ACTIVATION_PANEL);
  const [copyStatus, setCopyStatus] = useState<CopyStatus>("idle");

  // Load once + follow `activation_changed` (ACT-04: the expiry monitor
  // announces while the app runs, so the panel re-reads instead of
  // holding a snapshot that went stale). The disposed flag keeps a
  // stale run (StrictMode's double mount) from overwriting a newer one.
  useEffect(() => {
    let disposed = false;
    void getActivationStatus().then((status) => {
      if (!disposed) dispatch({ type: "loaded", status });
    });
    const subscription = onActivationChanged((status) => {
      if (!disposed) dispatch({ type: "loaded", status });
    });
    return () => {
      disposed = true;
      void subscription.then((unlisten) => unlisten());
    };
  }, []);

  const handleDraft = useCallback((value: string) => {
    setCopyStatus("idle");
    dispatch({ type: "draft", value });
  }, []);

  const handleSubmit = useCallback(async () => {
    if (!canSubmit(state)) {
      dispatch({ type: "submit" });
      return;
    }
    dispatch({ type: "submit" });
    try {
      const outcome = await activateWithCode(state.draft.trim());
      if (outcome.ok) {
        dispatch({ type: "accepted", status: outcome.status });
      } else {
        dispatch({ type: "refused", code: outcome.code, codeScope: outcome.codeScope ?? null });
      }
    } catch (error) {
      // The IPC wrapper never rejects; should one, the panel keeps its
      // last known status and says the attempt did not complete.
      console.warn("activation-panel: the activation attempt failed unexpectedly", error);
      dispatch({ type: "failed" });
    }
  }, [state]);

  const handleCopy = useCallback(async () => {
    const code = state.status?.deviceCode;
    if (code === undefined || code === null) return;
    try {
      await navigator.clipboard.writeText(code);
      setCopyStatus("copied");
    } catch (error) {
      console.warn("activation-panel: the device code could not be copied", error);
      setCopyStatus("failed");
    }
  }, [state]);

  return (
    <ActivationPanelView
      state={state}
      onDraft={handleDraft}
      onSubmit={() => void handleSubmit()}
      copyStatus={copyStatus}
      onCopy={() => void handleCopy()}
    />
  );
}
