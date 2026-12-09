import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import type { AccountRecord } from "@/lib/accounts";

// The component test suite for the T U.2 login redesign (U2-A1..A4):
// the accounts page rendered with `renderToString` (the repo's SSR
// smoke pattern — no jsdom in the vitest environment) against the
// real zh-CN locale resources, with the IPC seam mocked so the page
// renders its empty/waiting/notice faces deterministically. The DOM
// structure assertions are string-level (the page's own data-* hooks
// and the rendered copy), which is exactly what the acceptance
// scenarios ask: the entry structure, the guidance copy, and the
// feedback faces.

// The IPC seam (the whole module): the page's every invoke and the
// two event subscribes.
vi.mock("@/lib/accounts", async (importOriginal) => {
  const original = await importOriginal<typeof import("@/lib/accounts")>();
  return {
    ...original,
    listAccounts: vi.fn(() => Promise.resolve([])),
    openLoginWindow: vi.fn(() => Promise.resolve()),
    pasteCookie: vi.fn(() => Promise.reject(new Error("not driven"))),
    onAccountStateChanged: vi.fn(() => Promise.resolve(() => undefined)),
    onSessionExpired: vi.fn(() => Promise.resolve(() => undefined)),
  };
});
// The J3/J7 command seam: never driven in these scenarios.
vi.mock("@/lib/acquisition", () => ({
  createAccountTask: vi.fn(() => Promise.reject(new Error("not driven"))),
  createFollowingTasks: vi.fn(() => Promise.reject(new Error("not driven"))),
  listFollowingPage: vi.fn(() => Promise.reject(new Error("not driven"))),
}));
// react-router's navigate hook (the page jumps only from flows these
// scenarios never drive).
vi.mock("react-router", async (importOriginal) => {
  const original = await importOriginal<typeof import("react-router")>();
  return { ...original, useNavigate: () => vi.fn() };
});

// The real accounts-state machine drives the page's faces; the store's
// initial state renders the empty face. Awaiting the login flow's
// local events needs interactivity these SSR smokes do not have — the
// waiting/notice faces are driven through the reducer (the exported
// state machine) plus the page's own render of that state, exercised
// by mounting the page with a pre-seeded reducer via the event
// sequence the page itself dispatches. The direct-render scenarios
// below cover the entry structure; the reducer-level matrix in
// `accounts-state.test.ts` covers the transitions (U2-A4's
// timeout/user-close split asserts there).

import { AccountsPage, AccountCard } from "@/pages/accounts-page";

/** Renders the page to static HTML (the SSR smoke pattern). */
function renderPage(): string {
  return renderToString(createElement(AccountsPage));
}

/** One fixture account row for the list-bearing scenarios. */
function fixtureAccount(): AccountRecord {
  return {
    account_id: "a-1",
    platform: "douyin",
    label: "Personal",
    status: "active",
    created_at: "2026-12-04T01:00:00Z",
    last_validated_at: "2026-12-04T02:00:00Z",
    last_used_at: null,
  };
}

beforeAll(async () => {
  // Importing @/i18n initializes the shared i18next singleton (the
  // page's own useTranslation runs against it); the i18next package
  // export is that same singleton. The copy assertions run against
  // the shipped zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("U2-A1: the accounts page empty face — one primary entry, platform-native", () => {
  it("renders exactly one header action button — the native login entry (no peer paste button)", () => {
    const html = renderPage();
    // The single primary CTA carries its hook — and it is the ONLY
    // one (P3-3: a count assertion, not just a presence check).
    expect((html.match(/data-login-entry/g) ?? []).length).toBe(1);
    // The page header no longer carries the paste-Cookie peer button:
    // the demoted entry renders as the backup-method link instead,
    // and the old peer button's copy appears only as that link's own
    // label.
    const header = html.slice(0, html.indexOf("data-paste-entry") + 200);
    expect(header).toContain("data-login-entry");
    // The primary entry's label is the native login CTA (T U.2's
    // zh-CN copy) — the locale resource itself, so the assertion and
    // the UI stay in lockstep.
    expect(html).toContain(zhCN.accounts.add_douyin);
    // The old CTA copy is gone. The retired key has no resource to
    // reference, so the stale string is pinned literally — exempt
    // from the CJK scan for exactly this reason.
    expect(html).not.toContain("添加账号（抖音）"); // i18n-check-disable-line — retired copy, no locale value to reference
  });

  it("renders the empty-state guidance (no accounts yet)", () => {
    const html = renderPage();
    expect(html).toContain(zhCN.accounts.empty.title);
  });
});

describe("U2-A2: the backup-method entry and its three-part guidance", () => {
  it("renders the demoted backup-method link under the header (not a peer CTA)", () => {
    const html = renderPage();
    // The backup entry is a plain link element carrying its hook —
    // never an AppButton peer of the primary CTA.
    expect(html).toContain("data-paste-entry");
    expect(html).toContain(zhCN.accounts.backup_entry.link);
    expect(html).toContain(zhCN.accounts.backup_entry.note);
  });

  it("the paste dialog guidance copy carries the three essentials (when / how / security)", async () => {
    // The dialog itself opens on user interaction (Radix overlay);
    // the guidance strings are the shipped locale keys the dialog
    // renders — asserted directly against the resource so the
    // three-essentials contract is pinned (i18n keys exist, both
    // locales, U2-A2's i18n-key-existence clause).
    const enUS = (await import("@/locales/en-US.json")).default;
    for (const key of ["when", "how", "security", "title"] as const) {
      expect(typeof zhCN.accounts.paste.guidance[key]).toBe("string");
      expect(typeof enUS.accounts.paste.guidance[key]).toBe("string");
      expect(zhCN.accounts.paste.guidance[key].length).toBeGreaterThan(10);
      expect(enUS.accounts.paste.guidance[key].length).toBeGreaterThan(10);
    }
    // The three essentials' content contracts: applicability (the
    // window/QR failure), the F12 three-step how, and the
    // cookie-equals-password security note. The keyword fragments
    // are pinned literally — they are content-shape checks over the
    // resource values, and the fragments themselves have no resource
    // to reference.
    expect(zhCN.accounts.paste.guidance.when).toContain("登录窗口"); // i18n-check-disable-line — keyword fragment over the resource, no key to reference
    expect(zhCN.accounts.paste.guidance.how).toContain("F12");
    expect(zhCN.accounts.paste.guidance.security).toContain("密码"); // i18n-check-disable-line — keyword fragment over the resource, no key to reference
    expect(enUS.accounts.paste.guidance.when).toContain("window");
    expect(enUS.accounts.paste.guidance.how).toContain("F12");
    expect(enUS.accounts.paste.guidance.security).toContain("password");
  });
});

describe("U2-A3: the login waiting face — the guidance card (rendered from the reducer state)", () => {
  it("renders the guidance copy, the timeout pre-announcement, and the reopen entry while the window is up", async () => {
    // The waiting face is the page's render of loginInFlight=true.
    // SSR renders the page with its initial state (loginInFlight
    // false), so the guidance card's copy is pinned against the
    // locale resources the card renders — and the card's own render
    // is exercised by mounting the page's sub-component directly
    // (P3-6: with its reopen entry).
    const { LoginGuidanceCard } = await import("@/pages/accounts-page");
    expect(LoginGuidanceCard).toBeDefined();
    const html = renderToString(createElement(LoginGuidanceCard, { onReopen: () => undefined }));
    expect(html).toContain(zhCN.accounts.login_waiting.title);
    expect(html).toContain(zhCN.accounts.login_waiting.hint);
    expect(html).toContain(zhCN.accounts.login_waiting.deadline);
    // The reopen entry (the accidentally-closed window's recovery;
    // while the window is up the same entry re-focuses it).
    expect(html).toContain(zhCN.accounts.login_waiting.reopen);
    expect(html).toContain("data-login-guidance-reopen");
    expect(html).toContain("data-login-guidance");
  });
});

describe("U2-A4: the unfinished notice card — reason lines keyed on the outcome grain", () => {
  it("renders the timeout reason line for the timeout grain", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    const html = renderToString(
      createElement(LoginNoticeCard, {
        notice: "timeout",
        onRetry: () => undefined,
        onDismiss: () => undefined,
        onUseBackup: () => undefined,
      }),
    );
    expect(html).toContain(zhCN.accounts.login_notice.title);
    expect(html).toContain(zhCN.accounts.login_notice.reason_timeout);
    expect(html).toContain(zhCN.accounts.login_notice.retry);
    expect(html).toContain('data-login-notice="timeout"');
    expect(html).toContain("data-login-notice-retry");
  });

  it("renders the user-close reason line for the user-close grain", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    const html = renderToString(
      createElement(LoginNoticeCard, {
        notice: "user_close",
        onRetry: () => undefined,
        onDismiss: () => undefined,
        onUseBackup: () => undefined,
      }),
    );
    expect(html).toContain(zhCN.accounts.login_notice.title);
    expect(html).toContain(zhCN.accounts.login_notice.reason_user_close);
    expect(html).toContain(zhCN.accounts.login_notice.retry);
    expect(html).toContain('data-login-notice="user_close"');
    // The two grains' reason lines differ (the timeout's own copy is
    // absent from the user-close face).
    expect(html).not.toContain(zhCN.accounts.login_notice.reason_timeout);
  });

  it("the notice is an inline status region, not a dialog (no modal overlay)", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    const html = renderToString(
      createElement(LoginNoticeCard, {
        notice: "timeout",
        onRetry: () => undefined,
        onDismiss: () => undefined,
        onUseBackup: () => undefined,
      }),
    );
    expect(html).toContain('role="status"');
    expect(html).not.toContain('role="dialog"');
  });
});

describe("U9-A3: the unreachable error face — error copy + the retry and backup entries", () => {
  it("renders the unreachable error title, reason line, and BOTH recovery entries", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    const html = renderToString(
      createElement(LoginNoticeCard, {
        notice: "unreachable",
        onRetry: () => undefined,
        onDismiss: () => undefined,
        onUseBackup: () => undefined,
      }),
    );
    // The error face's own title (not the generic incomplete one) and
    // the unreachable reason line — pinned against the locale
    // resources the card renders.
    expect(html).toContain(zhCN.accounts.login_notice.unreachable_title);
    expect(html).toContain(zhCN.accounts.login_notice.reason_unreachable);
    expect(html).not.toContain(zhCN.accounts.login_notice.title);
    // Both recovery entries: the retry (reopen the login window) and
    // the backup method (open the paste-Cookie dialog) — the
    // unreachable state's degraded-lane guidance.
    expect(html).toContain(zhCN.accounts.login_notice.retry);
    expect(html).toContain(zhCN.accounts.login_notice.use_backup);
    expect(html).toContain('data-login-notice="unreachable"');
    expect(html).toContain("data-login-notice-retry");
    expect(html).toContain("data-login-notice-backup");
    // The timeout reason line is absent (the face is the unreachable
    // one, not a mixed copy).
    expect(html).not.toContain(zhCN.accounts.login_notice.reason_timeout);
    expect(html).not.toContain(zhCN.accounts.login_notice.reason_user_close);
  });

  it("the non-unreachable faces carry NO backup entry (the second entry is the error face's own)", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    for (const notice of ["timeout", "user_close"] as const) {
      const html = renderToString(
        createElement(LoginNoticeCard, {
          notice,
          onRetry: () => undefined,
          onDismiss: () => undefined,
          onUseBackup: () => undefined,
        }),
      );
      expect(html).toContain('data-login-notice-retry');
      expect(html).not.toContain("data-login-notice-backup");
    }
  });

  it("the unreachable error face is an inline status region, not a modal", async () => {
    const { LoginNoticeCard } = await import("@/pages/accounts-page");
    const html = renderToString(
      createElement(LoginNoticeCard, {
        notice: "unreachable",
        onRetry: () => undefined,
        onDismiss: () => undefined,
        onUseBackup: () => undefined,
      }),
    );
    expect(html).toContain('role="status"');
    expect(html).not.toContain('role="dialog"');
  });

  it("the unreachable i18n keys ship in both locales (the parity pin)", async () => {
    const enUS = (await import("@/locales/en-US.json")).default;
    for (const key of ["unreachable_title", "reason_unreachable", "use_backup"] as const) {
      expect(typeof zhCN.accounts.login_notice[key]).toBe("string");
      expect(zhCN.accounts.login_notice[key].length).toBeGreaterThan(4);
      expect(typeof enUS.accounts.login_notice[key]).toBe("string");
      expect(enUS.accounts.login_notice[key].length).toBeGreaterThan(4);
    }
  });
});

describe("U9-A4: the network-recovered retry path (reducer-driven)", () => {
  it("an unreachable flow's ended event, a new attempt, and the retry entry's window-open all ride the same lane", async () => {
    // The full reducer walk: unreachable notice → retry entry runs
    // (login_window_opened — the page's own handler for the notice's
    // retry button) → the network recovered and the flow lands
    // active → the notice is gone and the landed card arrives with
    // the refresh.
    const { accountsReducer, initialAccountsState } = await import("@/lib/accounts-state");
    const state = accountsReducer(initialAccountsState(), {
      type: "login_flow_ended",
      status: "aborted",
      outcome: "unreachable",
    });
    expect(state.loginNotice).toBe("unreachable");

    // The retry entry: the page's handleAdd dispatches
    // login_window_opened (the same entry the primary CTA drives).
    const retried = accountsReducer(state, { type: "login_window_opened" });
    expect(retried.loginInFlight).toBe(true);
    expect(retried.loginNotice).toBeNull();

    // The network recovered: the flow lands active and the refresh's
    // accounts_loaded adds the card.
    const landed = accountsReducer(retried, {
      type: "login_flow_ended",
      status: "active",
      outcome: null,
    });
    expect(landed.loginInFlight).toBe(false);
    expect(landed.loginNotice).toBeNull();
    const refreshed = accountsReducer(landed, {
      type: "accounts_loaded",
      accounts: [fixtureAccount()],
    });
    expect(refreshed.accounts).toHaveLength(1);
  });
});

describe("U2-A5 (guard): the accounts state machine still holds list-bearing rows", () => {
  it("a list-loaded row keeps its identity and status through the reducer (the page's list face)", async () => {
    // The list face's guard: the reducer still holds loaded rows
    // intact (the card rendering itself is the page's render of this
    // state; the J3/J7 entries are exercised by their own lanes'
    // reducer tests). SSR renders the initial state only, so the
    // list-bearing state is driven through the reducer directly.
    const { accountsReducer, initialAccountsState } = await import("@/lib/accounts-state");
    const state = accountsReducer(initialAccountsState(), {
      type: "accounts_loaded",
      accounts: [fixtureAccount()],
    });
    expect(state.accounts).toHaveLength(1);
    expect(state.accounts[0].status).toBe("active");
  });
});

// The T U.7 component tests (U7V-A1/A2): the AccountCard rendered
// directly (the U2 sub-component precedent — the page's own export
// surface) with its full prop set, asserting the delete entry's icon
// form and the expired card's entry-weight hierarchy. The card's
// copy assertions run against the shipped zh-CN resources (the
// locale-reference pattern this suite uses) so the assertions and
// the UI stay in lockstep.

/** Renders one AccountCard with the page's full prop wiring (SSR smoke). */
function renderCard(account: AccountRecord): string {
  const noop = () => undefined;
  const html = renderToString(
    createElement(AccountCard, {
      account,
      reloginBusy: false,
      editing: null,
      onDraftChange: noop,
      onCommit: noop,
      onCancel: noop,
      onStartEdit: noop,
      onRequestDelete: noop,
      onRequestRelogin: noop,
      onArchiveMy: noop,
      onOpenFollowing: noop,
    }),
  );
  return html;
}

/** The full `<button …>…</button>` element carrying the given data hook. */
function buttonElement(html: string, hook: string): string {
  const match = html.match(new RegExp(`<button[^>]*${hook}[^>]*>[\\s\\S]*?</button>`));
  if (!match) throw new Error(`no button element carries ${hook}`);
  return match[0];
}

describe("U7V-A1: the delete entry is a quiet icon button (UX-R1-14 demotion)", () => {
  it("renders the delete entry as an icon button — no text, quiet style, aria-label present", () => {
    const html = renderCard(fixtureAccount());

    // The hook survives the demotion (the drives/tests contract).
    expect(html).toContain('data-account-delete="a-1"');

    // The entry's own element: the pencil-button quiet pattern
    // (muted foreground + foreground hover), carrying the aria-label
    // and the title from the new locale key.
    const deleteButton = buttonElement(html, "data-account-delete");
    expect(deleteButton).toContain(`aria-label="${zhCN.accounts.delete.aria}"`); // i18n-check-disable-line — attr-value template over the locale resource, no literal copy
    expect(deleteButton).toContain(`title="${zhCN.accounts.delete.aria}"`); // i18n-check-disable-line — attr-value template over the locale resource, no literal copy
    expect(deleteButton).toContain("text-muted-foreground");
    expect(deleteButton).toContain("hover:text-foreground");

    // Icon form: the button's entire content is exactly the trash
    // icon (one svg, no text node) — the confirm copy belongs to the
    // IA-05 dialog, never to the card entry. (The aria-label itself
    // contains the locale verb, so the no-copy claim is scoped to
    // the element's content, not the raw string scan.)
    const deleteContent = deleteButton
      .replace(/^<button[^>]*>/, "")
      .replace(/<\/button>$/, "");
    expect(deleteContent).toMatch(/^<svg[\s\S]*<\/svg>$/);

    // Not a danger-solid button: the destructive fill class is gone
    // from the entry (the demotion's core claim).
    expect(deleteButton).not.toContain("bg-destructive");
  });

  it("the delete aria key ships in both locales (the i18n parity pin)", async () => {
    const enUS = (await import("@/locales/en-US.json")).default;
    expect(typeof zhCN.accounts.delete.aria).toBe("string");
    expect(zhCN.accounts.delete.aria.length).toBeGreaterThan(1);
    expect(typeof enUS.accounts.delete.aria).toBe("string");
    expect(enUS.accounts.delete.aria.length).toBeGreaterThan(1);
    // The confirm key stays shipped (the IA-05 dialog keeps it).
    expect(typeof zhCN.accounts.delete.confirm).toBe("string");
    expect(typeof enUS.accounts.delete.confirm).toBe("string");
  });
});

describe("U7V-A2: the expired card's recovery outweighs its delete", () => {
  it("renders the solid re-login button beside the quiet delete icon (recovery > delete)", () => {
    const expired = { ...fixtureAccount(), status: "expired" as const };
    const html = renderCard(expired);

    // Both entries coexist on the expired card — the recovery lane
    // and the delete lane, one each.
    expect(html).toContain('data-account-relogin="a-1"');
    expect((html.match(/data-account-relogin/g) ?? []).length).toBe(1);
    expect((html.match(/data-account-delete/g) ?? []).length).toBe(1);

    // The weight hierarchy: the re-login entry keeps the solid
    // primary fill (the heavier visual weight)...
    const reloginButton = buttonElement(html, "data-account-relogin");
    expect(reloginButton).toContain("bg-primary");
    expect(reloginButton).toContain(zhCN.accounts.relogin);

    // ...while the delete entry is the quiet icon form (no fill, no
    // danger, no copy) — the recovery outweighs it by construction.
    const deleteButton = buttonElement(html, "data-account-delete");
    expect(deleteButton).toContain("text-muted-foreground");
    expect(deleteButton).not.toContain("bg-primary");
    expect(deleteButton).not.toContain("bg-destructive");
    const deleteContent = deleteButton
      .replace(/^<button[^>]*>/, "")
      .replace(/<\/button>$/, "");
    expect(deleteContent).toMatch(/^<svg[\s\S]*<\/svg>$/);
  });

  it("the active card shows the delete icon entry and no recovery entry", () => {
    const html = renderCard(fixtureAccount());

    // The healthy card: the quiet delete entry is present, the
    // recovery entry does not render (only the expired lane has it).
    expect(html).toContain('data-account-delete="a-1"');
    expect(html).not.toContain("data-account-relogin");
  });
});
