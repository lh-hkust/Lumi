import { createElement, type ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import type { AccountRecord } from "@/lib/accounts";
import type { CookiesTxtDialogState } from "@/lib/accounts-state";

// The cookies.txt import surfaces' component scenarios (T 4.8 /
// FR-AC-03): the dialog's three faces — nothing chosen yet, an import in
// flight, and a refusal with its specific reason (a format refusal
// listing its line numbers) — rendered with the repo's SSR smoke pattern
// (renderToString — no jsdom in this environment) against the real
// zh-CN resources, plus the page's entry link and the landed note. Every
// CJK expectation references the locale resource, so the i18n gate stays
// clean.
//
// Radix's Dialog renders through a DOM portal that produces nothing
// under SSR, so the UI dialog layer is mocked into in-place wrappers —
// the library-organize-ui suite's precedent.

vi.mock("@/components/ui/dialog", () => {
  const passthrough = (slot: string) => {
    const wrapper = ({ children }: { children?: ReactNode }) =>
      createElement("div", { "data-mock-slot": slot }, children);
    return wrapper;
  };
  return {
    Dialog: ({ children, open }: { children?: ReactNode; open?: boolean }) =>
      open ? createElement("div", { "data-mock-slot": "dialog" }, children) : null,
    DialogTrigger: passthrough("trigger"),
    DialogClose: passthrough("close"),
    DialogPortal: passthrough("portal"),
    DialogOverlay: passthrough("overlay"),
    DialogContent: ({
      children,
      closeLabel,
      ...rest
    }: {
      children?: ReactNode;
      closeLabel?: string;
      [key: string]: unknown;
    }) => {
      // The close label is the adapter's concern; the mock drops it.
      void closeLabel;
      return createElement("div", { "data-mock-slot": "content", ...rest }, children);
    },
    DialogHeader: passthrough("header"),
    DialogFooter: passthrough("footer"),
    DialogTitle: passthrough("title"),
    DialogDescription: passthrough("description"),
  };
});

// The IPC seams: never driven in these scenarios (the page renders its
// initial state; the dialog is mounted directly with its state).
vi.mock("@/lib/accounts", async (importOriginal) => {
  const original = await importOriginal<typeof import("@/lib/accounts")>();
  return {
    ...original,
    listAccounts: vi.fn(() => Promise.resolve([])),
    importCookiesTxt: vi.fn(() => Promise.reject(new Error("not driven"))),
  };
});
vi.mock("@/lib/acquisition", () => ({
  createAccountTask: vi.fn(() => Promise.reject(new Error("not driven"))),
  createFollowingTasks: vi.fn(() => Promise.reject(new Error("not driven"))),
  listFollowingPage: vi.fn(() => Promise.reject(new Error("not driven"))),
}));
vi.mock("react-router", async (importOriginal) => {
  const original = await importOriginal<typeof import("react-router")>();
  return { ...original, useNavigate: () => vi.fn() };
});

import { AccountsPage } from "@/pages/accounts-page";
import { CookiesTxtImportDialog } from "@/components/cookies-txt-import-dialog";

const COPY = zhCN.accounts.cookies_txt;
const NOOP = () => undefined;

/** The dialog state (the reducer's own shape). */
function dialogState(overrides: Partial<CookiesTxtDialogState> = {}): CookiesTxtDialogState {
  return { fileName: null, busy: false, error: null, errorLines: [], ...overrides };
}

/** Renders the dialog with its props (SSR smoke). */
function renderDialog(state: CookiesTxtDialogState): string {
  return renderToString(
    createElement(CookiesTxtImportDialog, { state, onFile: NOOP, onClose: NOOP }),
  );
}

/** The single opening `<button …>` tag that carries the hook. */
function buttonTag(html: string, hook: string): string {
  const tag = (html.match(/<button[^>]*>/g) ?? []).find((candidate) => candidate.includes(hook));
  if (tag === undefined) throw new Error(`no button carries ${hook}`);
  return tag;
}

function isDisabled(tag: string): boolean {
  return tag.includes('disabled=""');
}

/** A fixture card for the reducer-driven note. */
const ACCOUNT: AccountRecord = {
  account_id: "acc-1",
  platform: "douyin",
  label: "douyin",
  status: "active",
  created_at: "2026-12-11T10:00:00Z",
  last_validated_at: "2026-12-11T10:00:00Z",
  last_used_at: null,
};

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("the page's cookies.txt entry (the J4 variant)", () => {
  it("empty state: the entry link sits under the header beside the backup method", () => {
    const html = renderToString(createElement(AccountsPage));
    expect(html).toContain("data-cookies-txt-entry");
    expect(html).toContain(COPY.entry_note);
    expect(html).toContain(COPY.entry_link);
    // The primary login entry stays the page's single header action.
    expect((html.match(/data-login-entry/g) ?? []).length).toBe(1);
    expect(html).not.toContain("data-cookies-txt-dialog");
  });
});

describe("the import dialog's faces", () => {
  it("empty state: nothing chosen yet — the guidance, the pick entry, and no error", () => {
    const html = renderDialog(dialogState());
    expect(html).toContain(COPY.title);
    expect(html).toContain(COPY.description);
    expect(html).toContain('data-cookies-txt-guidance="true"');
    expect(html).toContain(COPY.guidance.when);
    expect(html).toContain(COPY.guidance.how);
    expect(html).toContain(COPY.guidance.security);
    expect(html).toContain('data-cookies-txt-input="true"');
    const pick = buttonTag(html, 'data-cookies-txt-pick="true"');
    expect(isDisabled(pick)).toBe(false);
    expect(html).toContain(COPY.pick);
    expect(html).not.toContain("data-cookies-txt-file=");
    expect(html).not.toContain('role="alert"');
    expect(html).not.toContain("animate-spin");
  });

  it("normal state: a file is chosen and the import runs — the file name, the busy face, controls waiting", () => {
    const html = renderDialog(dialogState({ fileName: "douyin-cookies.txt", busy: true }));
    expect(html).toContain('data-cookies-txt-busy="true"');
    expect(html).toContain('data-cookies-txt-file="douyin-cookies.txt"');
    expect(html).toContain(COPY.picked.replace("{{name}}", "douyin-cookies.txt"));
    expect(html).toContain(COPY.running);
    expect(html).toContain("animate-spin");
    expect(isDisabled(buttonTag(html, 'data-cookies-txt-pick="true"'))).toBe(true);
    expect(isDisabled(buttonTag(html, 'data-cookies-txt-cancel="true"'))).toBe(true);
  });

  it("hostile state: a failed response renders its specific reason inline and the dialog stays open", () => {
    const html = renderDialog(
      dialogState({
        fileName: "export.json",
        error: "account_cookies_txt_not_netscape",
        errorLines: [1, 2, 3],
      }),
    );
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-cookies-txt-error="account_cookies_txt_not_netscape"');
    // The format refusal names its lines — the specific reason.
    expect(html).toContain(COPY.errors.not_netscape_lines.replace("{{lines}}", "1, 2, 3"));
    expect(html).not.toContain(COPY.errors.not_netscape + "");
    // The pick entry is reachable again, and the controls no longer wait.
    expect(isDisabled(buttonTag(html, 'data-cookies-txt-pick="true"'))).toBe(false);
    expect(isDisabled(buttonTag(html, 'data-cookies-txt-cancel="true"'))).toBe(false);
    expect(html).not.toContain("animate-spin");
  });

  it("hostile state: every other refusal reads its own copy, without a line list", () => {
    const cases: Array<[string, string]> = [
      ["account_cookies_txt_empty", COPY.errors.empty],
      ["account_cookies_txt_no_platform", COPY.errors.no_platform],
      ["account_cookies_txt_missing_keys", COPY.errors.missing_keys],
      ["account_cookies_txt_invalid", COPY.errors.invalid],
      ["account_cookies_txt_unverifiable", COPY.errors.unverifiable],
      ["account_cookies_txt_read_failed", COPY.errors.read_failed],
    ];
    for (const [code, copy] of cases) {
      const html = renderDialog(dialogState({ error: code, errorLines: [] }));
      expect(html).toContain(`data-cookies-txt-error="${code}"`);
      expect(html).toContain(copy);
    }
    // A format refusal without line numbers reads the general format copy.
    const format = renderDialog(
      dialogState({ error: "account_cookies_txt_not_netscape", errorLines: [] }),
    );
    expect(format).toContain(COPY.errors.not_netscape);
  });

  it("hostile state: a code the UI does not know falls back to the generic copy", () => {
    const html = renderDialog(dialogState({ error: "not-a-code-the-ui-knows", errorLines: [] }));
    expect(html).toContain(COPY.errors.task_failed);
  });
});

describe("the landed note (reducer-driven)", () => {
  it("renders what was imported and what was ignored, with the skipped lines when there are any", async () => {
    const { accountsReducer, initialAccountsState } = await import("@/lib/accounts-state");
    const opened = accountsReducer(initialAccountsState(), {
      type: "cookies_txt_dialog_opened",
    });
    const state = accountsReducer(opened, {
      type: "cookies_txt_submit_succeeded",
      account: ACCOUNT,
      imported: 6,
      otherDomain: 2,
      badLines: [3, 7],
    });
    expect(state.cookiesTxtNotice).toEqual({ imported: 6, otherDomain: 2, badLines: [3, 7] });
    expect(state.cookiesTxt).toBeNull();
    expect(state.accounts).toEqual([ACCOUNT]);
  });
});
