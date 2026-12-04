import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Account bindings (T 1.9 / FR-AC-01 / J4): the login window entry and
 * the account list, plus the `account_state_changed` event the login
 * flow reports through (state transitions are events, never modals).
 */

/** One account row — identity and status only (no session material). */
export interface AccountRecord {
  account_id: string;
  platform: string;
  label: string;
  status: string;
  created_at: string;
}

/** The login flow's state event: `active` (landed) or `aborted`. */
export interface LoginStateEvent {
  status: "active" | "aborted";
  account_id: string | null;
  platform: string;
}

/** The account command's failure surface. */
export interface AccountCommandError {
  code: string;
  message: string;
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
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
    if (typeof error === "object" && error !== null && "code" in error) {
      throw error as AccountCommandError;
    }
    throw { code: "account_window_failed", message: String(error) } satisfies AccountCommandError;
  }
}

/** Every account row, newest first — the accounts page's list. */
export async function listAccounts(): Promise<AccountRecord[]> {
  if (!hasTauriBridge()) return [];
  return invoke<AccountRecord[]>("list_accounts");
}

/** Subscribes to login state transitions; returns the unlisten. */
export function onAccountStateChanged(
  listener: (event: LoginStateEvent) => void,
): Promise<UnlistenFn> {
  return listen<LoginStateEvent>("account_state_changed", (event) => listener(event.payload));
}
