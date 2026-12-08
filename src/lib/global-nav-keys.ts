/**
 * The IA-02 page-key map (T U.5 batch D / UX-R1-06): the pure
 * "keydown -> navigation intent" resolution for the two missing thirds
 * of the global keyboard spec — Ctrl+1..5 switch the five primary
 * pages and Ctrl+, opens Settings. The Ctrl+V third already lives in
 * pages/library-page.tsx's paste listener; this module owns only the
 * page-switch intents.
 *
 * Why a pure module with injected seams (the repo's state-machine /
 * thin-wiring split, as the task's test strategy prefers): a window
 * keydown needs a DOM this vitest environment does not have, so the
 * mapping is a pure function of an event's modifier/key/target facts
 * (table-testable), and the listener body is a factory over injected
 * { navigate, currentPathname } seams — also table-testable, with the
 * navigate mock asserting the exact target route. app-layout.tsx owns
 * only the effect that adds/removes the window listener; the live-key
 * pass is the manual H1 scenario.
 */

/**
 * The five primary pages in IA §1 navigation order (Library / Tasks /
 * Accounts / Schedules / Settings) — the order the digits 1..5 follow.
 * Keep in sync with app-layout's PRIMARY_NAV (plus its Settings entry)
 * and App.tsx's primaryRoutes; the layout smoke test cross-checks it.
 */
export const NAV_KEY_ROUTES: readonly string[] = [
  "/",
  "/tasks",
  "/accounts",
  "/schedules",
  "/settings",
];

/** The whole IA-02 page-key table: event.key -> route, Ctrl/Cmd held. */
const KEY_TO_ROUTE: Readonly<Record<string, string>> = Object.freeze({
  // Digits 1..5 follow NAV_KEY_ROUTES by construction (one source of
  // truth for the order; a reordered nav cannot desync the keys).
  ...Object.fromEntries(NAV_KEY_ROUTES.map((route, index) => [String(index + 1), route])),
  // Ctrl+, opens Settings — IA-02's dedicated settings key.
  ",": "/settings",
});

/**
 * The keydown facts the resolution needs — a KeyboardEvent subset, so
 * synthetic events table-test the mapping without a DOM. The optional
 * members are what a real KeyboardEvent always carries but a
 * synthetic one may omit. `target` is `unknown` (duck-read in
 * isTypingTarget) so a real KeyboardEvent's `EventTarget | null` and
 * a synthetic literal shape both fit the same contract.
 */
export interface GlobalNavKeyEvent {
  readonly key: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
  /** Set when an earlier consumer already handled the event. */
  readonly defaultPrevented?: boolean;
  /** Present on a real KeyboardEvent; called for the keys we own. */
  readonly preventDefault?: () => void;
  readonly target?: unknown;
}

/**
 * True when focus sits in an element the user types into: typing a "2"
 * (or a comma) must never switch the page — UX-R1-06's suggested
 * exemption, the same stance as the Ctrl+V paste listener's editable
 * check, plus SELECT per the task spec. The target is duck-read (a
 * real EventTarget carries tagName/isContentEditable at runtime).
 */
export function isTypingTarget(target: unknown): boolean {
  const el = target as { isContentEditable?: boolean; tagName?: string } | null | undefined;
  return (
    el?.isContentEditable === true ||
    el?.tagName === "INPUT" ||
    el?.tagName === "TEXTAREA" ||
    el?.tagName === "SELECT"
  );
}

/**
 * Resolves a keydown to IA-02's navigation intent: the route to
 * switch to, or null when the event is not one of the page keys.
 *
 * Exact modifier match: the primary modifier is Ctrl (Windows) or
 * Meta (macOS) — either accepted, at least one required; Shift or Alt
 * held means the user pressed some other combination, and nothing
 * fires. Digits outside 1..5 and every other key resolve to null.
 */
export function resolveNavShortcut(event: GlobalNavKeyEvent): string | null {
  if (event.defaultPrevented) return null;
  if (event.shiftKey || event.altKey) return null;
  if (!event.ctrlKey && !event.metaKey) return null;
  if (isTypingTarget(event.target)) return null;
  return KEY_TO_ROUTE[event.key] ?? null;
}

/** The seams the window listener needs — injected so the wiring is
 * table-testable (a navigate mock plus a current-path probe). */
export interface GlobalNavControls {
  navigate: (to: string) => void;
  currentPathname: () => string;
}

/**
 * Builds the window keydown handler AppLayout wires: resolve the
 * intent, swallow the browser default for the keys we own, and jump —
 * except when already on the target page (IA-02's no-op clause, which
 * also keeps repeated presses from stacking history entries).
 */
export function createGlobalNavKeyDown(controls: GlobalNavControls) {
  return (event: GlobalNavKeyEvent): void => {
    const route = resolveNavShortcut(event);
    if (route === null) return;
    // We own this shortcut: keep any default browser behavior off it
    // (tab-switch combos in a plain browser, for one).
    event.preventDefault?.();
    if (controls.currentPathname() === route) return;
    controls.navigate(route);
  };
}
