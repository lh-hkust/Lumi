import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Account bindings (T 1.9 / FR-AC-01 / J4; T 3.1 / FR-AC-04; T 3.2 /
 * FR-AC-02; T 4.8 / FR-AC-03): the login window entry, the paste-Cookie
 * entry, the cookies.txt import entry, the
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

/**
 * The login flow's state event: `active` (landed) or `aborted` (given
 * up). On `aborted`, `outcome` carries the finer grain the page's
 * feedback copy keys on — `"timeout"` (the deadline closed the window),
 * `"user_close"` (the user closed it), or `"unreachable"` (the login
 * page never loaded — the network/proxy could not reach the platform,
 * T U.9 point 2); `null` on `active` and on the store-failure arm (the
 * generic incomplete copy). Presentation only — the state machine's
 * `aborted` semantics are unchanged.
 */
export interface LoginStateEvent {
  status: "active" | "aborted";
  account_id: string | null;
  platform: string;
  outcome: "timeout" | "user_close" | "unreachable" | null;
}

/**
 * The `session_expired` domain event's payload (T 3.3 / ACC-02): the
 * maintenance lane's `active → expired` announcement — account_id +
 * platform, nothing else (INV-ACC-01's payload contract). The accounts
 * page refreshes its card list on it (the expired badge is the page's
 * own status rendering); the task center's marker rides the failed
 * run rows' own `login_expired` reason.
 */
export interface SessionExpiredEvent {
  account_id: string;
  platform: string;
}

/** The paste command's outcome (FR-AC-02): the landed card plus the
 * ignored-lines note. */
export interface PasteLoginResult {
  account: AccountRecord;
  skipped_lines: number;
}

/** The cookies.txt import's outcome (FR-AC-03): the landed card plus
 * the parse's notes — counts and line numbers only, never cookie
 * content. */
export interface CookiesTxtImportResult {
  account: AccountRecord;
  /** Cookies stored for the platform domain. */
  imported: number;
  /** Cookies ignored because they belong to other domains. */
  other_domain: number;
  /** 1-based line numbers that did not parse (skipped). */
  bad_lines: number[];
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
  /** The 1-based line numbers a cookies.txt format refusal names
   * (FR-AC-03's specific reason); absent for every other refusal. */
  lines?: number[];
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

// ---------------------------------------------------------------------------
// DTO normalizers (defensive against serde drift — unknown status -> "aborted")
// ---------------------------------------------------------------------------

/** The set of valid session-status codes. */
const VALID_STATUSES: ReadonlySet<SessionStatus> = new Set([
  "logging_in",
  "active",
  "expired",
  "aborted",
]);

/** Normalizes a raw AccountRecord — an unknown `status` falls back to "aborted". */
export function normalizeAccountRecord(account: unknown): AccountRecord {
  const a = (account ?? {}) as Partial<AccountRecord>;
  const status = a.status && VALID_STATUSES.has(a.status) ? a.status : "aborted";
  return {
    account_id: typeof a.account_id === "string" ? a.account_id : "",
    platform: typeof a.platform === "string" ? a.platform : "",
    label: typeof a.label === "string" ? a.label : "",
    status,
    created_at: typeof a.created_at === "string" ? a.created_at : "",
    last_validated_at: a.last_validated_at ?? null,
    last_used_at: a.last_used_at ?? null,
  };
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
  return invoke<AccountRecord[]>("list_accounts").then((accounts) =>
    accounts.map(normalizeAccountRecord),
  );
}

/** Renames one account's label (H1); returns the updated card. */
export async function renameAccountLabel(accountId: string, label: string): Promise<AccountRecord> {
  try {
    return await invoke<AccountRecord>("rename_account_label", {
      accountId,
      label,
    }).then(normalizeAccountRecord);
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
    const result = await invoke<PasteLoginResult>("paste_cookie", { text });
    return { ...result, account: normalizeAccountRecord(result.account) };
  } catch (error) {
    throw commandError(error, "account_paste_unverifiable");
  }
}

/** A non-negative count; anything else reads as 0. */
function count(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

/** Normalizes a raw cookies.txt import outcome — a payload without its
 * notes reads as "nothing to report", never throws. */
export function normalizeCookiesTxtResult(value: unknown): CookiesTxtImportResult {
  const result = (value ?? {}) as Partial<CookiesTxtImportResult>;
  return {
    account: normalizeAccountRecord(result.account),
    imported: count(result.imported),
    other_domain: count(result.other_domain),
    bad_lines: Array.isArray(result.bad_lines)
      ? result.bad_lines.filter((line): line is number => typeof line === "number")
      : [],
  };
}

/**
 * The J4 cookies.txt variant (FR-AC-03): parse the browser-exported
 * Netscape cookies.txt text, keep the platform domain's cookies,
 * validate them, and land the account — or refuse with the specific
 * reason (the `account_cookies_txt_*` code family; a format refusal
 * additionally carries its line numbers). The file's text never echoes
 * back.
 */
export async function importCookiesTxt(text: string): Promise<CookiesTxtImportResult> {
  try {
    return normalizeCookiesTxtResult(await invoke<unknown>("import_cookies_txt", { text }));
  } catch (error) {
    throw commandError(error, "account_cookies_txt_failed");
  }
}

/**
 * FR-AC-06-A2's entry (T 3.3): re-logs into one **expired** account —
 * the same J4 login window, but a landed login recovers the named row
 * (its sealed cookies replaced, `expired → active` applied) instead of
 * inserting a new one. Outcomes arrive as `account_state_changed`
 * events; the command itself returns once the window is up. A row
 * that is not expired refuses with `account_relogin_invalid` (the
 * add-account lane is the new-row flow).
 */
export async function reloginAccount(accountId: string): Promise<void> {
  try {
    await invoke("relogin_account", { accountId });
  } catch (error) {
    throw commandError(error, "account_relogin_invalid");
  }
}

/** Subscribes to login state transitions; returns the unlisten. */
export function onAccountStateChanged(
  listener: (event: LoginStateEvent) => void,
): Promise<UnlistenFn> {
  return listen<LoginStateEvent>("account_state_changed", (event) => listener(event.payload));
}

/**
 * Subscribes to `session_expired` domain events (the maintenance lane's
 * invalidation announcements — ACC-02's non-modal reminder signal);
 * returns the unlisten.
 */
export function onSessionExpired(
  listener: (event: SessionExpiredEvent) => void,
): Promise<UnlistenFn> {
  return listen<SessionExpiredEvent>("session_expired", (event) => listener(event.payload));
}
