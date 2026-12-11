import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Activation model (T 4.6 / FR-SH-09): typed bindings over the activation
 * IPC (`ui/activation.rs`) and the normalizer that keeps a hostile payload
 * from reaching the UI as truth.
 *
 * The same module-per-concern pattern as `src/settings.ts`: the settings
 * page imports typed functions and never raw `invoke` calls. Both
 * functions answer a value instead of rejecting — a failed IPC call is
 * a state the panel renders ("unavailable"), never a thrown error that
 * leaves the page blank.
 */

/** The activation scopes (ACT-02): a code's and a build's edition. */
export const ACTIVATION_SCOPES = ["preview", "beta", "stable"] as const;

export type ActivationScopeName = (typeof ACTIVATION_SCOPES)[number];

function isActivationScope(value: unknown): value is ActivationScopeName {
  return (
    typeof value === "string" && (ACTIVATION_SCOPES as readonly string[]).includes(value)
  );
}

/** The states the Rust `ActivationState` serializes (snake_case). */
export const ACTIVATION_STATES = [
  "unactivated",
  "activated",
  "expired",
  "device_mismatch",
  "scope_mismatch",
  "invalid",
  "fingerprint_unavailable",
] as const;

export type ActivationState = (typeof ACTIVATION_STATES)[number];

/**
 * What the panel shows: a Rust state, or the frontend-only `unavailable`
 * (no service answered, the IPC failed, or the payload was unusable).
 */
export type ActivationView = ActivationState | "unavailable";

/** The activation snapshot the panel renders. */
export interface ActivationStatus {
  state: ActivationView;
  /** This device's code — what the user sends to the issuer. */
  deviceCode: string | null;
  /** Unix seconds, when a genuine code is in force (or lapsed). */
  activatedAt: number | null;
  /** Unix seconds, when the current code lapses; null for no expiry. */
  expiresAt: number | null;
  /** This build's scope (ACT-02); null when the payload did not carry it. */
  buildScope: ActivationScopeName | null;
  /** The stored code's scope, when a genuine one is stored (ACT-02). */
  codeScope: ActivationScopeName | null;
}

/** The snapshot shown when no usable answer exists — never "activated". */
export const UNAVAILABLE_STATUS: ActivationStatus = Object.freeze({
  state: "unavailable",
  deviceCode: null,
  activatedAt: null,
  expiresAt: null,
  buildScope: null,
  codeScope: null,
}) as ActivationStatus;

function isActivationState(value: unknown): value is ActivationState {
  return typeof value === "string" && (ACTIVATION_STATES as readonly string[]).includes(value);
}

function optionalTimestamp(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/**
 * Normalizes one IPC payload into an `ActivationStatus`.
 *
 * Hostile inputs — a missing or unknown `state`, a non-object, fields of
 * the wrong type — collapse to {@link UNAVAILABLE_STATUS}: the panel then
 * says the state is unknown and never claims "activated" on a payload it
 * could not read.
 */
export function normalizeActivationStatus(value: unknown): ActivationStatus {
  if (typeof value !== "object" || value === null) return UNAVAILABLE_STATUS;
  const candidate = value as {
    state?: unknown;
    deviceCode?: unknown;
    activatedAt?: unknown;
    expiresAt?: unknown;
    buildScope?: unknown;
    codeScope?: unknown;
  };
  if (!isActivationState(candidate.state)) return UNAVAILABLE_STATUS;
  return {
    state: candidate.state,
    deviceCode: typeof candidate.deviceCode === "string" ? candidate.deviceCode : null,
    activatedAt: optionalTimestamp(candidate.activatedAt),
    expiresAt: optionalTimestamp(candidate.expiresAt),
    buildScope: isActivationScope(candidate.buildScope) ? candidate.buildScope : null,
    codeScope: isActivationScope(candidate.codeScope) ? candidate.codeScope : null,
  };
}

/** The stable refusal codes of `activate_with_code` (the `errors.*` suffixes). */
export const ACTIVATION_ERROR_CODES = [
  "activation_invalid_code",
  "activation_bad_signature",
  "activation_device_mismatch",
  "activation_scope_mismatch",
  "activation_dev_signed",
  "activation_expired",
  "activation_gate_expired",
  "activation_gate_fingerprint_unavailable",
  "activation_fingerprint_unavailable",
  "activation_storage_unavailable",
  "activation_unavailable",
] as const;

export type ActivationErrorCode = (typeof ACTIVATION_ERROR_CODES)[number];

export function isActivationErrorCode(value: unknown): value is ActivationErrorCode {
  return typeof value === "string" && (ACTIVATION_ERROR_CODES as readonly string[]).includes(value);
}

/** One activation attempt's outcome: the new status, or the refusal's code (with the refused code's own edition, ACT-02). */
export type ActivationOutcome =
  | { ok: true; status: ActivationStatus }
  | {
      ok: false;
      code: ActivationErrorCode | "unknown";
      /** The refused code's scope, for the refusals whose copy names it. */
      codeScope?: ActivationScopeName | null;
    };

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Reads the activation snapshot. Never rejects: outside the shell, on an
 * IPC failure, or on an unusable payload the answer is
 * {@link UNAVAILABLE_STATUS}.
 */
export async function getActivationStatus(): Promise<ActivationStatus> {
  if (!hasTauriBridge()) return UNAVAILABLE_STATUS;
  try {
    return normalizeActivationStatus(await invoke<unknown>("get_activation_status"));
  } catch (error) {
    console.warn("activation: could not read the activation status", error);
    return UNAVAILABLE_STATUS;
  }
}

/**
 * Submits one activation code. Never rejects: a refusal arrives as its
 * stable code (each renders its own sentence), an unexpected failure as
 * `unknown`.
 */
export async function activateWithCode(code: string): Promise<ActivationOutcome> {
  if (!hasTauriBridge()) return { ok: false, code: "activation_unavailable" };
  try {
    const status = normalizeActivationStatus(await invoke<unknown>("activate_with_code", { code }));
    if (status.state !== "activated") return { ok: false, code: "unknown" };
    return { ok: true, status };
  } catch (error) {
    const refusal = error as { code?: unknown; codeScope?: unknown } | null;
    const code = isActivationErrorCode(refusal?.code) ? refusal.code : "unknown";
    const codeScope = isActivationScope(refusal?.codeScope) ? refusal.codeScope : null;
    return { ok: false, code, codeScope };
  }
}

/** The `activation_changed` domain event's name (ACT-04: the UI re-reads on it). */
export const ACTIVATION_CHANGED_EVENT = "activation_changed";

/**
 * Subscribes to the `activation_changed` event — the scheduler's expiry
 * monitor and the activation command both announce through it; returns
 * the unlisten.
 */
export function onActivationChanged(listener: (status: ActivationStatus) => void): Promise<UnlistenFn> {
  return listen<unknown>(ACTIVATION_CHANGED_EVENT, (event) =>
    listener(normalizeActivationStatus(event.payload)),
  );
}
