import { describe, expect, it } from "vitest";

import {
  MOBILE_TAB_LABEL_KEYS,
  MOBILE_TAB_ROUTES,
  parseViewParam,
  mobileTabActive,
  type MobileTabId,
} from "@/layouts/mobile-tabs";

// The D3 mapping's pure face (Phase 6 T 6.1, FR-MD-01-A2's route
// contract): the four tabs' destinations and their active decisions,
// table-driven. The full ruling's reasoning lives in
// interaction/information-architecture-mobile.md (the project archive).

describe("the tab map (four tabs, shared routes, no fork)", () => {
  it("the bar carries exactly the four D3 tabs in order", () => {
    expect(Object.keys(MOBILE_TAB_ROUTES)).toEqual(["library", "search", "add", "settings"]);
  });

  it("the three library tabs are views of the SAME route (mapping table)", () => {
    expect(MOBILE_TAB_ROUTES.library).toBe("/");
    expect(MOBILE_TAB_ROUTES.search).toBe("/?view=search");
    expect(MOBILE_TAB_ROUTES.add).toBe("/?view=add");
    expect(MOBILE_TAB_ROUTES.settings).toBe("/settings");
  });

  it("every tab label is a nav.* vocabulary key (i18n, no raw strings)", () => {
    expect(MOBILE_TAB_LABEL_KEYS).toEqual({
      library: "nav.library",
      search: "nav.search",
      add: "nav.add",
      settings: "nav.settings",
    });
  });
});

describe("parseViewParam (the mobile navigation's own vocabulary)", () => {
  const cases: { value: string | null; parsed: string | null }[] = [
    { value: null, parsed: null },
    { value: "", parsed: null },
    { value: "add", parsed: "add" },
    { value: "search", parsed: "search" },
    { value: "browse", parsed: null },
    { value: "ADD", parsed: null },
  ];
  for (const { value, parsed } of cases) {
    it(`${JSON.stringify(value)} parses to ${JSON.stringify(parsed)}`, () => {
      expect(parseViewParam(value)).toBe(parsed);
    });
  }
});

describe("mobileTabActive (the tab-active decision)", () => {
  const cases: { tab: MobileTabId; pathname: string; view: string | null; active: boolean; why: string }[] = [
    { tab: "library", pathname: "/", view: null, active: true, why: "the browse home" },
    { tab: "library", pathname: "/", view: "search", active: false, why: "the search view owns it" },
    { tab: "library", pathname: "/", view: "add", active: false, why: "the add view owns it" },
    { tab: "library", pathname: "/tasks", view: null, active: false, why: "a sub-page lights no tab" },
    { tab: "search", pathname: "/", view: "search", active: true, why: "the search view" },
    { tab: "search", pathname: "/", view: null, active: false, why: "the browse view" },
    { tab: "search", pathname: "/tasks", view: "search", active: false, why: "sub-page, view ignored" },
    { tab: "add", pathname: "/", view: "add", active: true, why: "the add (J1) view" },
    { tab: "add", pathname: "/", view: null, active: false, why: "the browse view" },
    { tab: "settings", pathname: "/settings", view: null, active: true, why: "the settings route" },
    { tab: "settings", pathname: "/settings", view: "logs", active: true, why: "the route owns its tab; a view is a library-route thing" },
    { tab: "settings", pathname: "/settings?section=logs", view: null, active: true, why: "prefix match, deep sections included" },
    { tab: "settings", pathname: "/", view: null, active: false, why: "not on the settings route" },
    { tab: "settings", pathname: "/accounts", view: null, active: false, why: "the demoted sub-page lights no tab" },
    { tab: "library", pathname: "/accounts", view: null, active: false, why: "the demoted sub-page lights no tab" },
    { tab: "add", pathname: "/schedules", view: null, active: false, why: "the demoted sub-page lights no tab" },
  ];
  for (const { tab, pathname, view, active, why } of cases) {
    it(`${tab} on ${pathname}${view ? `?view=${view}` : ""} → ${active} (${why})`, () => {
      expect(mobileTabActive(tab, pathname, view)).toBe(active);
    });
  }

  it("exactly one tab lights on every top-level destination (no double-lit bar)", () => {
    const destinations: [string, string | null][] = [
      ["/", null],
      ["/", "search"],
      ["/", "add"],
      ["/settings", null],
      ["/tasks", null],
      ["/accounts", null],
      ["/schedules", null],
    ];
    for (const [pathname, view] of destinations) {
      const lit = (["library", "search", "add", "settings"] as const).filter(
        (tab) => mobileTabActive(tab, pathname, view),
      );
      // The demoted sub-pages light none; every tab destination lights
      // exactly one.
      expect(lit.length).toBeLessThanOrEqual(1);
      if (pathname === "/settings" || pathname === "/") {
        expect(lit.length).toBe(1);
      }
    }
  });
});
