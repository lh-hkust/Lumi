import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Account bindings (T 1.9 / FR-AC-01 / J4; T 3.1 / FR-AC-04; T 3.2 /
 * FR-AC-02): the login window entry, the paste-Cookie entry, the
 * account card list, and the management trio (label rename, delete
 * preview, delete), plus the `account_state_changed` event the login
 * flow reports through (state transitions are events, never modals).
 *
 * No session material crosses this boundary: every DTO carries
 * identity, status, and audit facts only (INV-ACC-01). The paste's
 * text argument travels command-ward and never echoes back.
 */

/** The Session status vocabulary (the persisted codes, §2.2). */
export type SessionStatus = "logging_in" | "active" | "expired" | "aborted";

/** One account row — identity, status, and the audit triple only. */
export interface AccountRecord {
  account_id: string;
  platform: string;
  label: string;
  status: SessionStatus;
  created_at: string;
  /** RFC3339 UTC; stamped at the login landing (the login is the
   * first validation) and refreshed by every later validation. */
  last_validated_at: string | null;
  /** RFC3339 UTC; `null` until a task uses the session. */
  last_used_at: string | null;
}

/** The login flow's state event: `active` (landed) or `aborted`. */
export interface LoginStateEvent {
  status: "active" | "aborted";
  account_id: string | null;
  platform: string;
}

/** The paste command's outcome (FR-AC-02): the landed card plus the
 * ignored-lines note. */
export interface PasteLoginResult {
  account: AccountRecord;
  skipped_lines: number;
}

/** One task bound to an account — the delete dialog's list entry. */
export interface BoundTaskRef {
  task_id: number;
  display_name: string | null;
}

/** The delete-confirmation dialog's data (IA-05 / FR-AC-04-A2). */
export interface DeletePreview {
  account: AccountRecord;
  bound_tasks: BoundTaskRef[];
}

/** The completed deletion's facts. */
export interface DeleteOutcome {
  account_id: string;
  unbound_tasks: number;
}

/** The account command's failure surface. */
export interface AccountCommandError {
  code: string;
  message: string;
}

/** The label rule (mirror of the Rust `LABEL_MAX_CHARS`), in chars. */
export const LABEL_MAX_CHARS = 64;

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Coerces an invoke rejection into the command-error shape. */
function commandError(error: unknown, fallbackCode: string): AccountCommandError {
  if (typeof error === "object" && error !== null && "code" in error) {
    return error as AccountCommandError;
  }
  return { code: fallbackCode, message: String(error) } satisfies AccountCommandError;
}

/**
 * Opens the independent WebView login window (J4 step 1). The command
 * returns once the window is up; outcomes arrive as
 * `account_state_changed` events.
 */
export async function openLoginWindow(): Promise<void> {
  try {
    await invoke("open_login_window");
  } catch (error) {
    throw commandError(error, "account_window_failed");
  }
}

/** Every account row — the accounts page's card list (multi-account). */
export async function listAccounts(): Promise<AccountRecord[]> {
  if (!hasTauriBridge()) return [];
  return invoke<AccountRecord[]>("list_accounts");
}

/** Renames one account's label (H1); returns the updated card. */
export async function renameAccountLabel(
  accountId: string,
  label: string,
): Promise<AccountRecord> {
  try {
    return await invoke<AccountRecord>("rename_account_label", {
      accountId,
      label,
    });
  } catch (error) {
    throw commandError(error, "account_label_invalid");
  }
}

/** The delete-confirmation's data (IA-05 / A2): account + bound tasks. */
export async function previewDeleteAccount(accountId: string): Promise<DeletePreview> {
  try {
    return await invoke<DeletePreview>("preview_delete_account", { accountId });
  } catch (error) {
    throw commandError(error, "account_not_found");
  }
}

/** Deletes one account (A2: unbind the tasks, then remove the row). */
export async function deleteAccount(accountId: string): Promise<DeleteOutcome> {
  try {
    return await invoke<DeleteOutcome>("delete_account", { accountId });
  } catch (error) {
    throw commandError(error, "account_delete_failed");
  }
}

/**
 * The J4 paste variant (FR-AC-02): parse the pasted Cookie request
 * header, validate it against the platform, and land the account —
 * or refuse with the specific reason (the `account_paste_*` code
 * family). The pasted text never echoes back.
 */
export async function pasteCookie(text: string): Promise<PasteLoginResult> {
  try {
    return await invoke<PasteLoginResult>("paste_cookie", { text });
  } catch (error) {
    throw commandError(error, "account_paste_unverifiable");
  }
}

/** Subscribes to login state transitions; returns the unlisten. */
export function onAccountStateChanged(
  listener: (event: LoginStateEvent) => void,
): Promise<UnlistenFn> {
  return listen<LoginStateEvent>("account_state_changed", (event) => listener(event.payload));
}
