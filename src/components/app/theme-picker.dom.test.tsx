// @vitest-environment jsdom
import { createElement } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import { ThemePicker } from "@/components/app/theme-picker";
import { ThemeProvider } from "@/theme-provider";
import {
  deleteCustomTheme,
  getCustomThemes,
  saveCustomTheme,
  setReduceMotion,
  setTheme,
  type CustomTheme,
} from "@/theme";

// The theme picker's REAL-DOM interaction lane (M7 T7.1, DR-1 closure),
// complementary to the SSR smoke contract in theme-picker.test.tsx: a
// jsdom mount where clicks actually route through the theme context and
// apply to <html> (data-theme / .dark / inline palette), edit/delete fire
// their callbacks, and hostile custom DTOs stay selectable. The SSR suite
// keeps the rendered-string contract; this suite owns the live behavior
// renderToString cannot reach (no document application, no events).

beforeAll(async () => {
  // jsdom ships no matchMedia; the provider's OS-follow effect calls it.
  // matches:false pins system->light/warm and reduced-motion->off so the
  // document assertions below are deterministic.
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: false,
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

afterEach(async () => {
  cleanup();
  // The module store + <html> are shared state — reset for the next test.
  for (const theme of getCustomThemes()) deleteCustomTheme(theme.id);
  await setTheme("system");
  await setReduceMotion("system");
});

const SUNSET: CustomTheme = {
  schemaVersion: 1,
  id: "sunset",
  name: "My Sunset",
  base: "warm",
  overrides: { accentHue: 30 },
};

function renderPicker(onEditCustom = vi.fn()) {
  return render(createElement(ThemeProvider, null, createElement(ThemePicker, { onEditCustom })));
}

describe("preset selection applies to the document (live, not SSR)", () => {
  it("clicking night switches <html> to the night preset and dark mode", () => {
    const { container } = renderPicker();
    const night = container.querySelector('[data-theme-select="night"]');
    expect(night).not.toBeNull();
    fireEvent.click(night!);
    expect(document.documentElement.dataset.theme).toBe("night");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    expect(night!.getAttribute("aria-pressed")).toBe("true");
    const warm = container.querySelector('[data-theme-select="warm"]');
    expect(warm!.getAttribute("aria-pressed")).toBe("false");
  });

  it("clicking the system follower returns to the OS-resolved preset", () => {
    const { container } = renderPicker();
    fireEvent.click(container.querySelector('[data-theme-select="night"]')!);
    fireEvent.click(container.querySelector('[data-theme-select="system"]')!);
    // jsdom's matchMedia answers light, so system resolves to warm.
    expect(document.documentElement.dataset.theme).toBe("warm");
    expect(document.documentElement.classList.contains("dark")).toBe(false);
    expect(
      container.querySelector('[data-theme-select="system"]')!.getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("a preset card is a real focusable button (keyboard reachable)", () => {
    const { container } = renderPicker();
    const stream = container.querySelector('[data-theme-select="stream"]') as HTMLButtonElement;
    stream.focus();
    expect(document.activeElement).toBe(stream);
    fireEvent.click(stream);
    expect(document.documentElement.dataset.theme).toBe("stream");
  });
});

describe("custom cards: select / edit / delete through the context", () => {
  it("selecting a saved custom theme applies its derived palette inline", () => {
    saveCustomTheme(SUNSET);
    const { container } = renderPicker();
    const card = container.querySelector('[data-theme-select="custom:sunset"]');
    expect(card).not.toBeNull();
    fireEvent.click(card!);
    expect(document.documentElement.dataset.theme).toBe("warm"); // the base
    // The accent hue override (30) lands in the inline --primary variable.
    expect(document.documentElement.style.getPropertyValue("--primary")).toContain("30");
    expect(card!.getAttribute("aria-pressed")).toBe("true");
  });

  it("the edit action routes the definition to the editor callback", () => {
    saveCustomTheme(SUNSET);
    const onEditCustom = vi.fn();
    const { container } = renderPicker(onEditCustom);
    fireEvent.click(container.querySelector('[data-theme-edit="sunset"]')!);
    expect(onEditCustom).toHaveBeenCalledTimes(1);
    expect(onEditCustom.mock.calls[0][0]).toMatchObject({ id: "sunset", name: "My Sunset" });
  });

  it("the delete action removes the card from the grid and the store", () => {
    saveCustomTheme(SUNSET);
    const { container } = renderPicker();
    expect(container.querySelector('[data-theme-card="sunset"]')).not.toBeNull();
    fireEvent.click(container.querySelector('[data-theme-delete="sunset"]')!);
    expect(container.querySelector('[data-theme-card="sunset"]')).toBeNull();
    expect(getCustomThemes()).toHaveLength(0);
  });
});

describe("hostile custom DTOs stay usable (hostile- samples, DR-1)", () => {
  it("hostile-minimal: an id-only stored theme renders a card and selects without crashing", () => {
    saveCustomTheme({ id: "hostile-minimal" });
    const { container } = renderPicker();
    const card = container.querySelector('[data-theme-card="hostile-minimal"]');
    expect(card).not.toBeNull();
    expect(container.textContent).toContain(zhCN.settings.appearance.editor_unnamed);
    fireEvent.click(container.querySelector('[data-theme-select="custom:hostile-minimal"]')!);
    expect(document.documentElement.dataset.theme).toBe("warm");
  });

  it("hostile-dirty: dirty overrides are sanitized before the palette reaches <html>", () => {
    saveCustomTheme({
      id: "hostile-dirty",
      name: "Dirty",
      base: "warm",
      overrides: { accentHue: 9999, tokens: { "--background": "url(evil)" } },
    });
    const { container } = renderPicker();
    fireEvent.click(container.querySelector('[data-theme-select="custom:hostile-dirty"]')!);
    // 9999 wraps to 279; the illegal url() token never reaches the document.
    expect(document.documentElement.style.getPropertyValue("--primary")).toContain("279");
    expect(document.documentElement.getAttribute("style") ?? "").not.toContain("url(evil)");
  });
});
