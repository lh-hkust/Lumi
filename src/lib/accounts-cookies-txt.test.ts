import { afterEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";

import {
  importCookiesTxt,
  normalizeAccountRecord,
  normalizeCookiesTxtResult,
  type AccountRecord,
} from "@/lib/accounts";
import { cookiesTxtErrorKey } from "@/lib/cookies-txt-copy";
import { accountsReducer, initialAccountsState, type AccountsEvent } from "@/lib/accounts-state";

// The cookies.txt import's wrapper and state machine (T 4.8 / FR-AC-03):
// the command crosses the invoke seam with the file text, the answer
// normalizes defensively (a hostile payload never throws), a refusal
// keeps its stable code and its line numbers, and the dialog's lifecycle
// (open → pick → land / refuse-with-the-specific-reason) is pinned as
// events in → state out. The invoke seam is mocked (the
// library-organize suite's precedent).

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** A fixture landed card. */
const ACCOUNT: AccountRecord = {
  account_id: "acc-1",
  platform: "douyin",
  label: "douyin",
  status: "active",
  created_at: "2026-12-11T10:00:00Z",
  last_validated_at: "2026-12-11T10:00:00Z",
  last_used_at: null,
};

afterEach(() => {
  vi.clearAllMocks();
});

/** Drives the reducer from the initial state, returning the final one. */
function drive(events: AccountsEvent[]): ReturnType<typeof accountsReducer> {
  return events.reduce(accountsReducer, initialAccountsState());
}

describe("the import command", () => {
  it("crosses the seam with the file text and answers the outcome", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({
      account: ACCOUNT,
      imported: 6,
      other_domain: 2,
      bad_lines: [12],
    });
    await expect(importCookiesTxt("domain\tTRUE\t/\tFALSE\t0\tsid\tv")).resolves.toEqual({
      account: ACCOUNT,
      imported: 6,
      other_domain: 2,
      bad_lines: [12],
    });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("import_cookies_txt", {
      text: "domain\tTRUE\t/\tFALSE\t0\tsid\tv",
    });
  });

  it("a refusal keeps its stable code and the line numbers it names", async () => {
    vi.mocked(invoke).mockRejectedValueOnce({
      code: "account_cookies_txt_not_netscape",
      message: "no cookie line parsed",
      lines: [1, 2],
    });
    const failure = await importCookiesTxt("not a cookie file").catch((error: unknown) => error);
    expect(failure).toEqual({
      code: "account_cookies_txt_not_netscape",
      message: "no cookie line parsed",
      lines: [1, 2],
    });
  });

  it("a rejection without a command code reads as the generic import failure", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("no bridge"));
    const failure = await importCookiesTxt("x").catch((error: unknown) => error);
    expect(failure).toEqual({ code: "account_cookies_txt_failed", message: "Error: no bridge" });
  });
});

describe("hostile answers never throw", () => {
  it("an outcome without its notes reads as zeros and an empty line list", () => {
    expect(normalizeCookiesTxtResult(undefined)).toEqual({
      account: normalizeAccountRecord(undefined),
      imported: 0,
      other_domain: 0,
      bad_lines: [],
    });
    expect(normalizeCookiesTxtResult({})).toEqual({
      account: normalizeAccountRecord({}),
      imported: 0,
      other_domain: 0,
      bad_lines: [],
    });
  });

  it("malformed counts, a non-list line list, and a missing card are contained", () => {
    expect(
      normalizeCookiesTxtResult({
        imported: "six",
        other_domain: -3,
        bad_lines: "12",
        extra: true,
      }),
    ).toEqual({
      account: normalizeAccountRecord({}),
      imported: 0,
      other_domain: 0,
      bad_lines: [],
    });
    expect(
      normalizeCookiesTxtResult({
        account: { account_id: "acc-9", status: "not-a-status" },
        imported: 2,
        other_domain: 1,
        bad_lines: [3, "x", 7, null],
      }),
    ).toEqual({
      // The card's own normalizer coerces the unknown status.
      account: normalizeAccountRecord({ account_id: "acc-9", status: "not-a-status" }),
      imported: 2,
      other_domain: 1,
      bad_lines: [3, 7],
    });
  });

  it("a hostile answer crossing the seam still resolves", async () => {
    vi.mocked(invoke).mockResolvedValueOnce(null);
    const result = await importCookiesTxt("x");
    expect(result.imported).toBe(0);
    expect(result.account.status).toBe("aborted");
  });
});

describe("the refusal codes map to their copy keys", () => {
  it("each refusal code has its own copy; a format refusal with lines reads the line copy", () => {
    expect(cookiesTxtErrorKey("account_cookies_txt_empty")).toBe(
      "accounts.cookies_txt.errors.empty",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_not_netscape")).toBe(
      "accounts.cookies_txt.errors.not_netscape",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_not_netscape", true)).toBe(
      "accounts.cookies_txt.errors.not_netscape_lines",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_no_platform")).toBe(
      "accounts.cookies_txt.errors.no_platform",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_missing_keys")).toBe(
      "accounts.cookies_txt.errors.missing_keys",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_invalid")).toBe(
      "accounts.cookies_txt.errors.invalid",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_unverifiable")).toBe(
      "accounts.cookies_txt.errors.unverifiable",
    );
    expect(cookiesTxtErrorKey("account_cookies_txt_read_failed")).toBe(
      "accounts.cookies_txt.errors.read_failed",
    );
  });

  it("an unknown code (and the landing failure) falls back to the generic copy", () => {
    expect(cookiesTxtErrorKey("account_cookies_txt_failed")).toBe(
      "accounts.cookies_txt.errors.task_failed",
    );
    expect(cookiesTxtErrorKey("something-new", true)).toBe(
      "accounts.cookies_txt.errors.task_failed",
    );
  });
});

describe("the import dialog's lifecycle", () => {
  it("opens empty, and a picked file starts the import", () => {
    const opened = drive([{ type: "cookies_txt_dialog_opened" }]);
    expect(opened.cookiesTxt).toEqual({
      fileName: null,
      busy: false,
      error: null,
      errorLines: [],
    });
    const picked = accountsReducer(opened, {
      type: "cookies_txt_file_picked",
      fileName: "cookies.txt",
    });
    expect(picked.cookiesTxt).toEqual({
      fileName: "cookies.txt",
      busy: true,
      error: null,
      errorLines: [],
    });
  });

  it("a landing closes the dialog, heads the card list, and leaves the note", () => {
    const state = drive([
      { type: "cookies_txt_dialog_opened" },
      { type: "cookies_txt_file_picked", fileName: "cookies.txt" },
      {
        type: "cookies_txt_submit_succeeded",
        account: ACCOUNT,
        imported: 6,
        otherDomain: 2,
        badLines: [12],
      },
    ]);
    expect(state.cookiesTxt).toBeNull();
    expect(state.accounts).toEqual([ACCOUNT]);
    expect(state.cookiesTxtNotice).toEqual({ imported: 6, otherDomain: 2, badLines: [12] });
  });

  it("a refusal keeps the dialog open with the code and its line numbers", () => {
    const state = drive([
      { type: "cookies_txt_dialog_opened" },
      { type: "cookies_txt_file_picked", fileName: "cookies.txt" },
      {
        type: "cookies_txt_submit_failed",
        code: "account_cookies_txt_not_netscape",
        lines: [1, 2],
      },
    ]);
    expect(state.cookiesTxt).toEqual({
      fileName: "cookies.txt",
      busy: false,
      error: "account_cookies_txt_not_netscape",
      errorLines: [1, 2],
    });
    expect(state.accounts).toEqual([]);
    expect(state.cookiesTxtNotice).toBeNull();
  });

  it("picking another file clears the previous refusal", () => {
    const state = drive([
      { type: "cookies_txt_dialog_opened" },
      { type: "cookies_txt_submit_failed", code: "account_cookies_txt_empty", lines: [] },
      { type: "cookies_txt_file_picked", fileName: "again.txt" },
    ]);
    expect(state.cookiesTxt).toEqual({
      fileName: "again.txt",
      busy: true,
      error: null,
      errorLines: [],
    });
  });

  it("while busy the dialog cannot be closed, and events without a dialog are no-ops", () => {
    const busy = drive([
      { type: "cookies_txt_dialog_opened" },
      { type: "cookies_txt_file_picked", fileName: "cookies.txt" },
    ]);
    expect(accountsReducer(busy, { type: "cookies_txt_dialog_closed" })).toBe(busy);
    const initial = initialAccountsState();
    expect(accountsReducer(initial, { type: "cookies_txt_dialog_closed" })).toBe(initial);
    expect(
      accountsReducer(initial, {
        type: "cookies_txt_submit_succeeded",
        account: ACCOUNT,
        imported: 1,
        otherDomain: 0,
        badLines: [],
      }),
    ).toBe(initial);
  });

  it("opening the dialog again clears the previous landing's note", () => {
    const state = drive([
      { type: "cookies_txt_dialog_opened" },
      {
        type: "cookies_txt_submit_succeeded",
        account: ACCOUNT,
        imported: 3,
        otherDomain: 0,
        badLines: [],
      },
      { type: "cookies_txt_dialog_opened" },
    ]);
    expect(state.cookiesTxtNotice).toBeNull();
    expect(state.cookiesTxt).not.toBeNull();
  });
});
