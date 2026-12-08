import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import { NAV_KEY_ROUTES } from "@/lib/global-nav-keys";
import { AppLayout } from "@/layouts/app-layout";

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

/** Renders the layout inside an in-memory router (SSR smoke pattern). */
function renderLayout(): string {
  return renderToString(
    createElement(MemoryRouter, { initialEntries: ["/"] }, createElement(AppLayout)),
  );
}

describe("U5D-A1 wiring: the layout renders the five primary routes the digits target", () => {
  it("every NAV_KEY_ROUTES route appears as a nav link (the key map and the nav cannot desync)", () => {
    const html = renderLayout();
    for (const route of NAV_KEY_ROUTES) {
      expect(html).toContain(`href="${route}"`);
    }
    // All five labels render from the locale resources (no raw keys).
    for (const label of Object.values(zhCN.nav)) {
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
