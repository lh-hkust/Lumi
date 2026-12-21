// @vitest-environment jsdom
import { createElement } from "react";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import { LibraryCard } from "@/components/library-browser";
import { NavShell as MobileShell } from "@/layouts/nav-shell.mobile";
import { ThemeProvider } from "@/theme-provider";
import { normalizeEntry } from "@/lib/library";
import { LONG_PRESS_MS, LONG_PRESS_MOVE_TOLERANCE_PX } from "@/components/app/long-press";

// The touch-lane REAL-DOM interaction suite (Phase 6 T 6.1,
// FR-MD-01-A3/N1), complementary to the pure tables in long-press.test.ts
// and the SSR contract in nav-shell.mobile.test.tsx: a jsdom mount where
// the pointer events actually route through the card's gesture wiring —
// the touch lane mounts the more-menu through the long-press timer and
// never through the compatibility mouseenter a tap fires, the desktop
// lane keeps its hover behavior, dismissal unmounts (PB-4), and the
// mobile tab state still switches under the reduced-motion kill.

const ORGANIZE = {
  selecting: false,
  selected: false,
  onToggle: () => undefined,
  onTag: () => undefined,
  onGroup: () => undefined,
};

/** The pointer capability under test — the matchMedia mock reads it. */
let hoverCapable = true;

beforeAll(async () => {
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: query === "(hover: hover)" ? hoverCapable : false,
      media: query,
      onchange: null,
      addListener: () => undefined,
      removeListener: () => undefined,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      dispatchEvent: () => false,
    }),
  });
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  hoverCapable = true;
  document.documentElement.removeAttribute("data-reduced-motion");
});

/** Mounts one card against the current pointer capability. */
function mountCard() {
  const entry = normalizeEntry({ platform: "douyin", work_id: "t61-dom", title: "t61" });
  return render(
    createElement(
      ThemeProvider,
      null,
      createElement(MemoryRouter, { initialEntries: ["/"] }, createElement(LibraryCard, { entry, ...ORGANIZE })),
    ),
  );
}

describe("A3: the touch lane never mounts the hover layer", () => {
  it("a touch-first pointer: the compatibility mouseenter does not mount the actions", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.mouseEnter(card);
    expect(container.querySelector("[data-card-more]")).toBeNull();
    // The tap's focus channel stays disarmed too (A3's no-hover-remount
    // rule covers the tap focus, not just the mouseenter).
    fireEvent.focus(card);
    expect(container.querySelector("[data-card-more]")).toBeNull();
  });

  it("a touch-first pointer: the long-press timer mounts the more-menu", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.pointerDown(card, { pointerType: "touch", clientX: 10, clientY: 10 });
    expect(container.querySelector("[data-card-more]")).toBeNull();
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS);
    });
    const more = container.querySelector("[data-card-more]");
    expect(more).not.toBeNull();
    expect(container.querySelector("[data-card-tag]")).not.toBeNull();
    expect(container.querySelector("[data-card-group]")).not.toBeNull();
  });

  it("finger jitter within the tolerance does not cancel the hold", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.pointerDown(card, { pointerType: "touch", clientX: 10, clientY: 10 });
    fireEvent.pointerMove(card, {
      pointerType: "touch",
      clientX: 10 + LONG_PRESS_MOVE_TOLERANCE_PX - 2,
      clientY: 10,
    });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS);
    });
    expect(container.querySelector("[data-card-more]")).not.toBeNull();
  });

  it("a move past the tolerance reads as a scroll and never mounts", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.pointerDown(card, { pointerType: "touch", clientX: 10, clientY: 10 });
    fireEvent.pointerMove(card, {
      pointerType: "touch",
      clientX: 10 + LONG_PRESS_MOVE_TOLERANCE_PX + 20,
      clientY: 10,
    });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS * 2);
    });
    expect(container.querySelector("[data-card-more]")).toBeNull();
  });

  it("a tap (up before the mark) never mounts — the details overlay owns taps", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.pointerDown(card, { pointerType: "touch", clientX: 10, clientY: 10 });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS - 100);
    });
    fireEvent.pointerUp(card, { pointerType: "touch" });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS * 2);
    });
    expect(container.querySelector("[data-card-more]")).toBeNull();
  });

  it("an outside pointerdown dismisses the mounted menu (PB-4 discipline)", () => {
    hoverCapable = false;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.pointerDown(card, { pointerType: "touch", clientX: 10, clientY: 10 });
    act(() => {
      vi.advanceTimersByTime(LONG_PRESS_MS);
    });
    expect(container.querySelector("[data-card-more]")).not.toBeNull();
    // A down on the toolbar (outside the card, outside [data-card-more]).
    fireEvent.pointerDown(document.body, { pointerType: "touch" });
    expect(container.querySelector("[data-card-more]")).toBeNull();
  });
});

describe("A3: the desktop lane keeps its hover behavior (regression equivalence)", () => {
  it("a hover-capable pointer: mouseenter mounts, mouseleave unmounts", () => {
    hoverCapable = true;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.mouseEnter(card);
    expect(container.querySelector("[data-card-more]")).not.toBeNull();
    expect(container.querySelector("[data-card-tag]")).not.toBeNull();
    fireEvent.mouseLeave(card);
    expect(container.querySelector("[data-card-more]")).toBeNull();
  });

  it("keyboard focus mounts the layer (the focus channel is the desktop's)", () => {
    hoverCapable = true;
    const { container } = mountCard();
    const card = container.querySelector("[data-entry-work-id]")!;
    fireEvent.focus(card);
    expect(container.querySelector("[data-card-more]")).not.toBeNull();
  });
});

describe("N1: the tab state still switches under the reduced-motion kill", () => {
  it("with data-reduced-motion active, the current tab follows the view parameter", () => {
    document.documentElement.dataset.reducedMotion = "true";
    const add = render(
      createElement(
        ThemeProvider,
        null,
        createElement(MemoryRouter, { initialEntries: ["/?view=add"] }, createElement(MobileShell, null, null)),
      ),
    );
    const isCurrent = (tab: string) =>
      add.container.querySelector(`[data-mobile-tab="${tab}"]`)?.getAttribute("aria-current");
    expect(isCurrent("add")).toBe("page");
    expect(isCurrent("library")).toBeNull();

    cleanup();
    const search = render(
      createElement(
        ThemeProvider,
        null,
        createElement(MemoryRouter, { initialEntries: ["/?view=search"] }, createElement(MobileShell, null, null)),
      ),
    );
    expect(
      search.container.querySelector('[data-mobile-tab="search"]')?.getAttribute("aria-current"),
    ).toBe("page");
    expect(
      search.container.querySelector('[data-mobile-tab="add"]')?.getAttribute("aria-current"),
    ).toBeNull();
  });

  it("the mobile shell writes its variant attribute (the CSS face's scope)", () => {
    render(
      createElement(
        ThemeProvider,
        null,
        createElement(MemoryRouter, { initialEntries: ["/"] }, createElement(MobileShell, null, null)),
      ),
    );
    expect(document.documentElement.dataset.appVariant).toBe("mobile");
    // The labels render from the shipped resources (locale parity holds
    // on the real DOM path too).
    expect(document.body.textContent).toContain(zhCN.nav.add);
  });
});
