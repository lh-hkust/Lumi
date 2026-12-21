/**
 * The mobile bottom-tab map (Phase 6 T 6.1, FR-MD-01 — the D3 mapping
 * ruling): the PC five pages become four tabs whose destinations are
 * the SAME routes (no fork), three of them views of the library route
 * distinguished by the `view` URL parameter. Pure, table-tested beside
 * this module; nav-shell.mobile.tsx owns only the rendering.
 *
 * The ruling's full reasoning (user-journey walkthrough) lives in the
 * project archive: interaction/information-architecture-mobile.md.
 *   browse  → /             (the library browse — home)
 *   search  → /?view=search (the library's search surface, focused)
 *   add     → /?view=add    (the J1 paste surface + inline task rows)
 *   settings → /settings    (+ the guidance sections that host the
 *                            demoted tasks/accounts/schedules entries)
 * The `view` parameter is written ONLY by this navigation (the desktop
 * never navigates with it), persists in the URL (the tab's active
 * state derives from it), and changes nothing but the entry focus.
 */

/** The four tabs, in bar order. */
export type MobileTabId = "library" | "search" | "add" | "settings";

/** The i18n keys of the tab labels (nav.* vocabulary, literal-typed). */
export const MOBILE_TAB_LABEL_KEYS = {
  library: "nav.library",
  search: "nav.search",
  add: "nav.add",
  settings: "nav.settings",
} as const satisfies Record<MobileTabId, string>;

/** Each tab's destination (the shared-route mapping table). */
export const MOBILE_TAB_ROUTES: Record<MobileTabId, string> = {
  library: "/",
  search: "/?view=search",
  add: "/?view=add",
  settings: "/settings",
};

/**
 * The view parameter's admitted values (the mobile navigation's own
 * vocabulary; anything else reads as no view).
 */
export type LibraryViewParam = "add" | "search";

/** Parses the URL's view parameter into the admitted vocabulary. */
export function parseViewParam(value: string | null): LibraryViewParam | null {
  return value === "add" || value === "search" ? value : null;
}

/**
 * The tab-active decision (pure): the three library tabs split by the
 * view parameter, settings by its route prefix. Sub-pages (/tasks,
 * /accounts, /schedules — the demoted entries) light no tab, which is
 * honest: the user is below the tab layer.
 */
export function mobileTabActive(
  tab: MobileTabId,
  pathname: string,
  view: string | null,
): boolean {
  const parsed = parseViewParam(view);
  switch (tab) {
    case "library":
      return pathname === "/" && parsed === null;
    case "search":
      return pathname === "/" && parsed === "search";
    case "add":
      return pathname === "/" && parsed === "add";
    case "settings":
      return pathname.startsWith("/settings");
  }
}
