/**
 * The cookies.txt import's refusal codes → locale keys (T 4.8 /
 * FR-AC-03). The backend is the authority on every refusal — the UI
 * never pre-decides a malformed file — so the copy below is reachable
 * exactly when the engine refused. Each code is a distinct, specific
 * reason (FR-AC-03: a format error is reported explicitly); an unknown code
 * falls back to the
 * generic failure copy.
 */

const COOKIES_TXT_ERROR_KEYS = {
  account_cookies_txt_empty: "accounts.cookies_txt.errors.empty",
  account_cookies_txt_not_netscape: "accounts.cookies_txt.errors.not_netscape",
  account_cookies_txt_not_netscape_lines: "accounts.cookies_txt.errors.not_netscape_lines",
  account_cookies_txt_no_platform: "accounts.cookies_txt.errors.no_platform",
  account_cookies_txt_missing_keys: "accounts.cookies_txt.errors.missing_keys",
  account_cookies_txt_invalid: "accounts.cookies_txt.errors.invalid",
  account_cookies_txt_unverifiable: "accounts.cookies_txt.errors.unverifiable",
  account_cookies_txt_read_failed: "accounts.cookies_txt.errors.read_failed",
  unknown: "accounts.cookies_txt.errors.task_failed",
} as const;

export type CookiesTxtErrorKey =
  (typeof COOKIES_TXT_ERROR_KEYS)[keyof typeof COOKIES_TXT_ERROR_KEYS];

/**
 * The locale key of a cookies.txt refusal's stable code. A format
 * refusal that names line numbers reads its own copy (the lines are the
 * reason).
 */
export function cookiesTxtErrorKey(code: string, hasLines = false): CookiesTxtErrorKey {
  if (code === "account_cookies_txt_not_netscape" && hasLines) {
    return "accounts.cookies_txt.errors.not_netscape_lines";
  }
  return (
    COOKIES_TXT_ERROR_KEYS[code as keyof typeof COOKIES_TXT_ERROR_KEYS] ??
    "accounts.cookies_txt.errors.task_failed"
  );
}
