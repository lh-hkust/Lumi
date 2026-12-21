import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import { normalizeEntry } from "@/lib/library";
import { NavShell as DesktopShell } from "@/layouts/nav-shell";
import { NavShell as MobileShell } from "@/layouts/nav-shell.mobile";
import { MOBILE_TAB_ROUTES } from "@/layouts/mobile-tabs";
import { ThemeProvider } from "@/theme-provider";

// The mobile bottom tab bar's SSR render contract (Phase 6 T 6.1,
// FR-MD-01-A2): the four D3 tabs render as real links with locale
// labels, the J1 entry (the add tab) is reachable, and hostile data
// inside the shell's children renders without a white screen. The
// same-interface check binds the two variant files (multiplatform
// §4.3): both shells export NavShell({ children }) and both render
// the children they are given.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders one shell inside the router + theme provider (SSR smoke). */
function renderShell(shell: typeof DesktopShell, route = "/"): string {
  return renderToString(
    createElement(
      MemoryRouter,
      { initialEntries: [route] },
      createElement(ThemeProvider, null, createElement(shell, null, createElement("p", null, "CONTENT"))),
    ),
  );
}

describe("the variant shells share one interface (multiplatform §4.3)", () => {
  it("both NavShell({ children }) implementations render the children", () => {
    const desktop = renderShell(DesktopShell);
    expect(desktop).toContain("CONTENT");
    const mobile = renderShell(MobileShell);
    expect(mobile).toContain("CONTENT");
  });

  it("the desktop shell carries the rail; the mobile shell carries the tab bar", () => {
    expect(renderShell(DesktopShell)).toContain('data-app-sidebar="true"');
    const mobile = renderShell(MobileShell);
    expect(mobile).toContain('data-mobile-tabbar="true"');
    expect(mobile).not.toContain('data-app-sidebar="true"');
    expect(renderShell(DesktopShell)).not.toContain("data-mobile-tabbar");
  });
});

describe("A2: the four D3 tabs render (browse/search/add/settings)", () => {
  it("every tab is a real link with its route and locale label", () => {
    const html = renderShell(MobileShell);
    for (const [tab, route] of Object.entries(MOBILE_TAB_ROUTES)) {
      expect(html).toContain(`href="${route}"`);
      expect(html).toContain(`data-mobile-tab="${tab}"`);
    }
    // The labels come from the shipped zh-CN resources (no raw keys).
    expect(html).toContain(zhCN.nav.library);
    expect(html).toContain(zhCN.nav.search);
    expect(html).toContain(zhCN.nav.add);
    expect(html).toContain(zhCN.nav.settings);
  });

  it("the J1 entry is reachable: the add tab links the focused smart-bar view", () => {
    const html = renderShell(MobileShell);
    expect(html).toContain('href="/?view=add"');
    expect(html).toContain('data-mobile-tab="add"');
  });

  it("the bar is a labelled nav with icon+label pairs (a11y, real links)", () => {
    const html = renderShell(MobileShell);
    expect(html).toContain("data-mobile-tabbar");
    // The four icon glyphs render (lucide svg carries data-lucide-less
    // svg markup — assert the label spans and the nav's aria label).
    expect(html).toContain(zhCN.app.brand);
    expect((html.match(/data-mobile-tab=/g) ?? []).length).toBe(4);
  });
});

describe("A2: the tab-active state follows the view parameter", () => {
  /** One tab's full anchor tag (aria-current may precede data-mobile-tab). */
  function anchorOf(html: string, tab: string): string {
    const at = html.indexOf(`data-mobile-tab="${tab}"`);
    expect(at, `the ${tab} tab renders`).toBeGreaterThan(-1);
    const start = html.lastIndexOf("<a ", at);
    const end = html.indexOf(">", at);
    return html.slice(start, end + 1);
  }

  it("the browse tab is current on the bare library route", () => {
    const html = renderShell(MobileShell, "/");
    expect(anchorOf(html, "library")).toContain('aria-current="page"');
    expect(anchorOf(html, "search")).not.toContain('aria-current="page"');
    expect(anchorOf(html, "add")).not.toContain('aria-current="page"');
  });

  it("the add tab is current on its view, none other", () => {
    const html = renderShell(MobileShell, "/?view=add");
    for (const tab of ["library", "search", "add", "settings"]) {
      const current = anchorOf(html, tab).includes('aria-current="page"');
      expect(current).toBe(tab === "add");
    }
  });

  it("the search tab is current on its view", () => {
    const html = renderShell(MobileShell, "/?view=search");
    expect(anchorOf(html, "search")).toContain('aria-current="page"');
    expect(anchorOf(html, "library")).not.toContain('aria-current="page"');
  });

  it("the settings tab is current on its route", () => {
    const html = renderShell(MobileShell, "/settings");
    expect(anchorOf(html, "settings")).toContain('aria-current="page"');
    expect(anchorOf(html, "library")).not.toContain('aria-current="page"');
  });
});

describe("A2: hostile data inside the shell does not white-screen", () => {
  it("a missing-field DTO renders its card content inside the mobile shell", () => {
    const sparse = normalizeEntry({ platform: "douyin", work_id: "hx-t61", title: null });
    const html = renderToString(
      createElement(
        MemoryRouter,
        { initialEntries: ["/"] },
        createElement(
          MobileShell,
          null,
          createElement("main", null, createElement("div", { "data-content-column": "true" }, String(sparse.work_id))),
        ),
      ),
    );
    expect(html).toContain("hx-t61");
    expect(html).toContain('data-mobile-tabbar="true"');
  });

  it("a failed-response child (the load-failed copy) renders beside the bar", () => {
    const html = renderToString(
      createElement(
        MemoryRouter,
        { initialEntries: ["/"] },
        createElement(
          MobileShell,
          null,
          createElement("main", null, createElement("div", { "data-content-column": "true" }, zhCN.library.browse.load_failed)),
        ),
      ),
    );
    expect(html).toContain(zhCN.library.browse.load_failed);
    expect(html).toContain('data-mobile-tabbar="true"');
  });
});
