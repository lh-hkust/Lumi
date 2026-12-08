import { describe, expect, it, vi } from "vitest";

import {
  createGlobalNavKeyDown,
  isTypingTarget,
  NAV_KEY_ROUTES,
  resolveNavShortcut,
  type GlobalNavKeyEvent,
} from "@/lib/global-nav-keys";

// The IA-02 page-key table tests (T U.5 batch D / UX-R1-06):
// U5D-A1/A2 (the digit -> route map and Ctrl+,), U5D-A3 (the typing
// exemption), and U5D-A4 (the exact-modifier match). Synthetic event
// subsets — no DOM needed, the repo's pure-table preference.

/** The five primary pages in IA §1 order (Library..Settings). */
const IA_ORDER = ["/", "/tasks", "/accounts", "/schedules", "/settings"] as const;

/** A synthetic keydown shaped like the subset the resolver reads. */
function keyEvent(overrides: Partial<GlobalNavKeyEvent> = {}): GlobalNavKeyEvent {
  return {
    key: "1",
    ctrlKey: true,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    target: null,
    ...overrides,
  };
}

describe("U5D-A1: Ctrl+1..5 resolve to the five primary routes (IA §1 order)", () => {
  it("the exported route table IS the IA §1 order (Library/Tasks/Accounts/Schedules/Settings)", () => {
    expect(NAV_KEY_ROUTES).toEqual(IA_ORDER);
  });

  it.each(IA_ORDER.map((route, index) => ({ index, route })))(
    "Ctrl+$index resolves to $route",
    ({ index, route }) => {
      expect(resolveNavShortcut(keyEvent({ key: String(index + 1) }))).toBe(route);
    },
  );

  it("Digits 0 and 6+ are not page keys (IA-02 defines only 1..5)", () => {
    for (const key of ["0", "6", "7", "9"]) {
      expect(resolveNavShortcut(keyEvent({ key }))).toBeNull();
    }
  });
});

describe("U5D-A2: Ctrl+, resolves to the settings route", () => {
  it("Ctrl+, (key ',') opens /settings", () => {
    expect(resolveNavShortcut(keyEvent({ key: "," }))).toBe("/settings");
  });

  it("Ctrl+5 and Ctrl+, agree on the settings route", () => {
    expect(resolveNavShortcut(keyEvent({ key: "5" }))).toBe("/settings");
    expect(resolveNavShortcut(keyEvent({ key: "," }))).toBe("/settings");
  });
});

describe("U5D-A3: the typing exemption (focus in an editable)", () => {
  it.each([
    { tagName: "INPUT" },
    { tagName: "TEXTAREA" },
    { tagName: "SELECT" },
    { isContentEditable: true },
  ])(
    "Ctrl+1..5 / Ctrl+, resolve to null when the target is $tagName / editable $isContentEditable",
    (target) => {
      for (const key of ["1", "2", "3", "4", "5", ","]) {
        expect(resolveNavShortcut(keyEvent({ key, target }))).toBeNull();
      }
    },
  );

  it("isTypingTarget is false for a plain element and a null target", () => {
    expect(isTypingTarget({ tagName: "DIV" })).toBe(false);
    expect(isTypingTarget(null)).toBe(false);
    expect(isTypingTarget(undefined)).toBe(false);
  });
});

describe("U5D-A4: exact modifier match (bare keys and extra modifiers never fire)", () => {
  it("A bare digit or comma (no Ctrl/Meta) resolves to null", () => {
    for (const key of ["1", "2", "3", "4", "5", ","]) {
      expect(resolveNavShortcut(keyEvent({ key, ctrlKey: false, metaKey: false }))).toBeNull();
    }
  });

  it("Ctrl+Shift+digit does not fire (another combination, not ours)", () => {
    for (const key of ["1", "2", "3", "4", "5", ","]) {
      expect(resolveNavShortcut(keyEvent({ key, shiftKey: true }))).toBeNull();
    }
  });

  it("Ctrl+Alt+digit does not fire either", () => {
    expect(resolveNavShortcut(keyEvent({ key: "1", altKey: true }))).toBeNull();
    expect(resolveNavShortcut(keyEvent({ key: ",", altKey: true }))).toBeNull();
  });

  it("Meta alone (the macOS reading of the spec) still fires", () => {
    expect(resolveNavShortcut(keyEvent({ key: "2", ctrlKey: false, metaKey: true }))).toBe(
      "/tasks",
    );
    expect(resolveNavShortcut(keyEvent({ key: ",", ctrlKey: false, metaKey: true }))).toBe(
      "/settings",
    );
  });

  it("An event an earlier consumer already handled (defaultPrevented) is left alone", () => {
    expect(resolveNavShortcut(keyEvent({ defaultPrevented: true }))).toBeNull();
  });

  it("Other keys (letters, arrows) resolve to null", () => {
    for (const key of ["a", "v", "ArrowLeft", "Enter", ""]) {
      expect(resolveNavShortcut(keyEvent({ key }))).toBeNull();
    }
  });
});

describe("the listener wiring: createGlobalNavKeyDown (navigate called with the exact route)", () => {
  it("dispatches navigate with the resolved route (Ctrl+2 -> /tasks)", () => {
    const navigate = vi.fn();
    const handler = createGlobalNavKeyDown({ navigate, currentPathname: () => "/" });
    handler(keyEvent({ key: "2" }));
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(navigate).toHaveBeenCalledWith("/tasks");
  });

  it("Ctrl+, dispatches navigate('/settings') (U5D-A2 at the wiring level)", () => {
    const navigate = vi.fn();
    const handler = createGlobalNavKeyDown({ navigate, currentPathname: () => "/" });
    handler(keyEvent({ key: "," }));
    expect(navigate).toHaveBeenCalledWith("/settings");
  });

  it("no navigation when already on the target page (IA-02's no-op clause)", () => {
    const navigate = vi.fn();
    const handler = createGlobalNavKeyDown({ navigate, currentPathname: () => "/tasks" });
    handler(keyEvent({ key: "2" }));
    expect(navigate).not.toHaveBeenCalled();
  });

  it("calls preventDefault on the keys it owns", () => {
    const preventDefault = vi.fn();
    const handler = createGlobalNavKeyDown({
      navigate: vi.fn(),
      currentPathname: () => "/",
    });
    handler(keyEvent({ key: "1", preventDefault }));
    expect(preventDefault).toHaveBeenCalledTimes(1);
  });

  it("does not navigate for a bare digit at the wiring level either", () => {
    const navigate = vi.fn();
    const handler = createGlobalNavKeyDown({ navigate, currentPathname: () => "/" });
    handler(keyEvent({ key: "3", ctrlKey: false, metaKey: false }));
    expect(navigate).not.toHaveBeenCalled();
  });

  it("the target page probe is read at dispatch time (the route is live, not captured)", () => {
    const navigate = vi.fn();
    let current = "/";
    const handler = createGlobalNavKeyDown({ navigate, currentPathname: () => current });
    // From the library page the key fires and moves us to tasks.
    handler(keyEvent({ key: "2" }));
    expect(navigate).toHaveBeenCalledTimes(1);
    // The app re-rendered after the move: the same key is now a no-op.
    current = "/tasks";
    handler(keyEvent({ key: "2" }));
    expect(navigate).toHaveBeenCalledTimes(1);
    // The user went back (clicked the rail): the same key fires again.
    current = "/";
    handler(keyEvent({ key: "2" }));
    expect(navigate).toHaveBeenCalledTimes(2);
  });
});
