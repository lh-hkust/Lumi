/**
 * The journey surfaces' shared copy maps (T 1.9 → T 2.6): the stable
 * error-code → locale-key table and the drawer's content-switch rows.
 *
 * Extracted from the library page when the J2 batch card (T 2.6) grew
 * a second consumer for the same vocabulary — the J1 config drawer and
 * the J2 advanced drawer render one `errors.<code>` spelling and one
 * switch-row set, never two. Pure data + pure functions; no React.
 */

/** The stable error codes → locale keys (the Rust `ALL_CODES` mirror);
 * the typed `t()` takes literal keys, so the closed code set maps
 * explicitly — an unknown code falls back to the network copy. */
export const ERROR_KEYS = {
  network: "errors.network",
  rate_limited: "errors.rate_limited",
  login_expired: "errors.login_expired",
  paid_content: "errors.paid_content",
  drm_content: "errors.drm_content",
  target_not_public: "errors.target_not_public",
  target_not_found: "errors.target_not_found",
  unsupported_link: "errors.unsupported_link",
  short_link_unresolved: "errors.short_link_unresolved",
  deferred_target: "errors.deferred_target",
  sign_failure: "errors.sign_failure",
  disk_full: "errors.disk_full",
  disk_error: "errors.disk_error",
  invalid_naming_template: "errors.invalid_naming_template",
  no_content_selected: "errors.no_content_selected",
  no_content_available: "errors.no_content_available",
  cancelled: "errors.cancelled",
  interrupted: "errors.interrupted",
  page_limit_exceeded: "errors.page_limit_exceeded",
  task_state_changed: "errors.task_state_changed",
  unknown: "errors.network",
} as const;

/**
 * The Shell's own command refusals → locale keys (T 4.6 / FR-SH-09).
 * These are not pipeline failure codes — the closed set above mirrors
 * the Rust `ALL_CODES` — they are answered by the command layer before
 * any run exists (the activation gate, whose refusal follows the
 * activation state's own stable code: never activated, expired, or
 * an unreadable device identifier).
 */
export const SHELL_ERROR_KEYS = {
  activation_required: "errors.activation_required",
  activation_gate_expired: "errors.activation_gate_expired",
  activation_gate_fingerprint_unavailable: "errors.activation_gate_fingerprint_unavailable",
  update_no_channel: "errors.update_no_channel",
  update_check_failed: "errors.update_check_failed",
  update_bad_signature: "errors.update_bad_signature",
  update_download_failed: "errors.update_download_failed",
  update_not_downloaded: "errors.update_not_downloaded",
  update_debug_install: "errors.update_debug_install",
  update_jobs_active: "errors.update_jobs_active",
} as const;

/** The gate's stable refusal codes (the go-activate action rides on the prompt, not the key). */
export const ACTIVATION_GATE_CODES = [
  "activation_required",
  "activation_gate_expired",
  "activation_gate_fingerprint_unavailable",
] as const;

/** True when a stable code is one of the activation gate's refusals. */
export function isActivationGateCode(code: string): boolean {
  return (ACTIVATION_GATE_CODES as readonly string[]).includes(code);
}

/** Every error-code → locale-key mapping the journey surfaces read through. */
export type ErrorKey =
  | (typeof ERROR_KEYS)[keyof typeof ERROR_KEYS]
  | (typeof SHELL_ERROR_KEYS)[keyof typeof SHELL_ERROR_KEYS];

/** The locale key of a stable error code. */
export function errorKey(code: string): ErrorKey {
  if (code in SHELL_ERROR_KEYS) {
    return SHELL_ERROR_KEYS[code as keyof typeof SHELL_ERROR_KEYS];
  }
  return ERROR_KEYS[code as keyof typeof ERROR_KEYS] ?? "errors.network";
}

/** The drawers' content-switch rows: i18n labels over the switch keys —
 * the J1 config drawer and the J2 advanced drawer share them (the content
 * switches are the same five whatever the journey). */
export const SWITCH_ROWS = [
  { key: "video", labelKey: "library.drawer.switches.video" },
  { key: "cover", labelKey: "library.drawer.switches.cover" },
  { key: "music", labelKey: "library.drawer.switches.music" },
  { key: "avatar", labelKey: "library.drawer.switches.avatar" },
  { key: "metadata_json", labelKey: "library.drawer.switches.metadata_json" },
] as const;
