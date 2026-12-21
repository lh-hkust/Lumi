import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import { NAV_KEY_ROUTES } from "@/lib/global-nav-keys";
import { AppLayout } from "@/layouts/app-layout";
import { ThemeProvider } from "@/theme-provider";

// The AppLayout smoke test (T U.5 batch D): the SSR render pins the
// nav half of the key contract — the five primary routes the digits
// 1..5 target are exactly the routes the layout's own nav renders, in
// IA §1 order, with the settings entry at the rail bottom. If anyone
// reorders the nav or renames a route, the key map desyncs and this
// test is what catches it. The keydown wiring itself (the window
// listener registration) needs a DOM this environment does not carry
// — the event->navigate mapping is table-tested in
// global-nav-keys.test.ts (the navigate mock asserts the exact route),
// and the live-key pass is H1's manual scenario.

beforeAll(async () => {
  // The shared i18next singleton (the layout's useTranslation runs
  // against it at render time); copy assertions run on the shipped
  // zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders the layout inside an in-memory router + the theme provider
 * (SSR smoke pattern; M6 T6.5: the layout reads the resolved preset for
 * the rail toggle and night's ambient field). */
function renderLayout(): string {
  return renderToString(
    createElement(
      MemoryRouter,
      { initialEntries: ["/"] },
      createElement(ThemeProvider, null, createElement(AppLayout)),
    ),
  );
}

describe("U5D-A1 wiring: the layout renders the five primary routes the digits target", () => {
  it("every NAV_KEY_ROUTES route appears as a nav link (the key map and the nav cannot desync)", () => {
    const html = renderLayout();
    for (const route of NAV_KEY_ROUTES) {
      expect(html).toContain(`href="${route}"`);
    }
    // All five desktop labels render from the locale resources (no raw
    // keys). nav.search / nav.add are the mobile tabs' vocabulary (T 6.1's
    // D3 mapping) — the mobile shell's contract pins those.
    const desktopNavLabels = [
      zhCN.nav.library,
      zhCN.nav.tasks,
      zhCN.nav.accounts,
      zhCN.nav.schedules,
      zhCN.nav.settings,
    ];
    for (const label of desktopNavLabels) {
      expect(html).toContain(label);
    }
  });

  it("the nav entries appear in IA §1 order (Library, Tasks, Accounts, Schedules, then Settings)", () => {
    const html = renderLayout();
    const positions = (
      [
        ["/", zhCN.nav.library],
        ["/tasks", zhCN.nav.tasks],
        ["/accounts", zhCN.nav.accounts],
        ["/schedules", zhCN.nav.schedules],
        ["/settings", zhCN.nav.settings],
      ] as const
    ).map(([route, label]) => {
      // NavLink renders the href; the label sits after the icon svg.
      const hrefIndex = html.indexOf(`href="${route}"`);
      expect(hrefIndex).toBeGreaterThanOrEqual(0);
      const labelIndex = html.indexOf(label, hrefIndex);
      expect(labelIndex).toBeGreaterThan(hrefIndex);
      return labelIndex;
    });
    // Strictly increasing label positions = the IA order on screen.
    for (let i = 1; i < positions.length; i++) {
      expect(positions[i]).toBeGreaterThan(positions[i - 1]);
    }
  });
});

describe("M6 T6.5 A1: the Mac-style shell faces", () => {
  it("renders the brand mark beside the wordmark (the T6.4 primitive, wired)", () => {
    const html = renderLayout();
    // The jar mark's mask rect (currentColor-driven, never an <img>).
    expect(html).toContain('fill="currentColor"');
    expect(html).toContain(zhCN.app.brand);
    expect(html).toContain(zhCN.app.brand_sub);
    expect(html).not.toContain("<img");
  });

  it("renders the sidebar chrome and the inset floating content card", () => {
    const html = renderLayout();
    expect(html).toContain("data-app-sidebar");
    expect(html).toContain("app-sidebar");
    expect(html).toContain("content-card");
    expect(html).toContain("rounded-xl");
    // The reading-width column consumes the theme token directly.
    expect(html).toContain("var(--content-max)");
  });

  it("the rail starts expanded; the collapse toggle is night-only (absent on the default preset)", () => {
    const html = renderLayout();
    expect(html).toContain('data-sidebar-collapsed="false"');
    // The SSR default preset is warm (system resolves light without a
    // window): no user toggle, and no ambient field on a light theme.
    expect(html).not.toContain("data-sidebar-toggle");
    expect(html).not.toContain("ambient-field");
  });
});
