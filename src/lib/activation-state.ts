import {
  type ActivationErrorCode,
  type ActivationScopeName,
  type ActivationStatus,
  type ActivationView,
} from "@/lib/activation";

/**
 * The activation panel's state machine (T 4.6 / FR-SH-09) — pure, so the
 * read/submit round trips are table-tested here while the panel stays a
 * thin shell (the repo's state-machine / thin-wiring rule).
 *
 * The machine never loses a refusal's reason: each refused code keeps its
 * own stable error code for the copy layer, and a submit is refused
 * locally (no IPC call) while the field is empty.
 */

/** The panel's shown failure: a backend refusal code, the local empty-field check, or an unexpected failure. */
export type ActivationPanelError = ActivationErrorCode | "required" | "unknown";

export interface ActivationPanelState {
  /** The last snapshot read; `null` until the first read settles. */
  status: ActivationStatus | null;
  /** The activation-code field's text. */
  draft: string;
  /** A submission is in flight. */
  busy: boolean;
  /** The last failure; `null` while nothing is wrong. */
  error: ActivationPanelError | null;
  /** The refused code's own edition, for the refusals whose copy names it (ACT-02). */
  errorScope: ActivationScopeName | null;
  /** The last submission activated this device — the transient confirmation. */
  justActivated: boolean;
}

export const INITIAL_ACTIVATION_PANEL: ActivationPanelState = Object.freeze({
  status: null,
  draft: "",
  busy: false,
  error: null,
  errorScope: null,
  justActivated: false,
}) as ActivationPanelState;

export type ActivationPanelEvent =
  | { type: "loaded"; status: ActivationStatus }
  | { type: "draft"; value: string }
  | { type: "submit" }
  | { type: "accepted"; status: ActivationStatus }
  | { type: "refused"; code: ActivationErrorCode | "unknown"; codeScope?: ActivationScopeName | null }
  | { type: "failed" };

/** Applies one event; returns the same object when nothing changes. */
export function activationReducer(
  state: ActivationPanelState,
  event: ActivationPanelEvent,
): ActivationPanelState {
  switch (event.type) {
    case "loaded":
      if (state.status === event.status) return state;
      return { ...state, status: event.status };
    case "draft":
      if (state.draft === event.value) return state;
      return { ...state, draft: event.value, error: null, justActivated: false };
    case "submit": {
      if (state.busy || !offersForm(state)) return state;
      if (!hasDraft(state)) return { ...state, error: "required", justActivated: false };
      return { ...state, busy: true, error: null, errorScope: null, justActivated: false };
    }
    case "accepted":
      return {
        ...state,
        status: event.status,
        draft: "",
        busy: false,
        error: null,
        errorScope: null,
        justActivated: true,
      };
    case "refused":
      return {
        ...state,
        busy: false,
        error: event.code,
        errorScope: event.codeScope ?? null,
        justActivated: false,
      };
    case "failed":
      return { ...state, busy: false, error: "unknown", errorScope: null, justActivated: false };
  }
}

/** The field is non-blank (the only local validation — shape is the backend's call). */
export function hasDraft(state: ActivationPanelState): boolean {
  return state.draft.trim() !== "";
}

/** Whether the activation form is offered: a snapshot exists, the device is not activated, and a code can be checked. */
export function offersForm(state: ActivationPanelState): boolean {
  const view = state.status?.state;
  return (
    view !== undefined &&
    view !== "activated" &&
    view !== "unavailable" &&
    view !== "fingerprint_unavailable"
  );
}

/** Whether a submit would start an IPC call right now. */
export function canSubmit(state: ActivationPanelState): boolean {
  return offersForm(state) && !state.busy && hasDraft(state);
}

/** Whether the panel still waits for its first snapshot. */
export function isLoading(state: ActivationPanelState): boolean {
  return state.status === null;
}

/** The activation states → locale keys (the user reads copy, never a state name). */
export const ACTIVATION_STATE_KEYS = {
  unactivated: "settings.activation.state.unactivated",
  activated: "settings.activation.state.activated",
  expired: "settings.activation.state.expired",
  device_mismatch: "settings.activation.state.device_mismatch",
  scope_mismatch: "settings.activation.state.scope_mismatch",
  invalid: "settings.activation.state.invalid",
  fingerprint_unavailable: "settings.activation.state.fingerprint_unavailable",
  unavailable: "settings.activation.state.unavailable",
} as const satisfies Record<ActivationView, string>;

/**
 * The panel's failures → locale keys. Every backend refusal keeps its own
 * sentence (FR-SH-09 asks that an invalid code and another device's
 * code read differently): an invalid code, a forged one, another
 * device's and an expired one must never read the same.
 */
export const ACTIVATION_PANEL_ERROR_KEYS = {
  activation_invalid_code: "errors.activation_invalid_code",
  activation_bad_signature: "errors.activation_bad_signature",
  activation_device_mismatch: "errors.activation_device_mismatch",
  activation_scope_mismatch: "errors.activation_scope_mismatch",
  activation_dev_signed: "errors.activation_dev_signed",
  activation_expired: "errors.activation_expired",
  activation_gate_expired: "errors.activation_gate_expired",
  activation_gate_fingerprint_unavailable: "errors.activation_gate_fingerprint_unavailable",
  activation_fingerprint_unavailable: "errors.activation_fingerprint_unavailable",
  activation_storage_unavailable: "errors.activation_storage_unavailable",
  activation_unavailable: "errors.activation_unavailable",
  required: "settings.activation.code_required",
  unknown: "settings.activation.failed",
} as const satisfies Record<ActivationPanelError, string>;

/**
 * The refusal codes whose copy names the refused code's own edition
 * (ACT-02): the panel interpolates the `{{edition}}` from
 * `state.errorScope`.
 */
export function errorNamesEdition(
  error: ActivationPanelError,
): error is "activation_scope_mismatch" | "activation_dev_signed" {
  return error === "activation_scope_mismatch" || error === "activation_dev_signed";
}
