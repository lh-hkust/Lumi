// @vitest-environment jsdom
import { createElement } from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import { AppearanceSections } from "@/components/settings-sections";
import { ThemeProvider } from "@/theme-provider";
import {
  deleteCustomTheme,
  getCustomThemes,
  saveCustomTheme,
  setReduceMotion,
  setTheme,
  type CustomTheme,
} from "@/theme";

// The appearance panel's REAL-DOM interaction lane (M7 T7.1, DR-1 closure),
// complementary to the SSR mount contract in appearance-settings.test.tsx:
// a jsdom mount of the live panel where the reduce-motion segment writes
// <html data-reduced-motion>, preset clicks apply to the document, saving
// from the editor adds a card to the same panel's grid, and the grid's edit
// action loads the definition back into the editor. The store CRUD lanes
// stay table-tested in theme.test.ts; this suite owns the wired panel.

beforeAll(async () => {
  // jsdom ships no matchMedia; the provider's OS-follow effect calls it.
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

function renderPanel() {
  return render(createElement(ThemeProvider, null, createElement(AppearanceSections)));
}

describe("the live panel mounts and wires its three cards", () => {
  it("renders the preset grid, the editor and the motion control together", () => {
    const { container } = renderPanel();
    expect(container.querySelector('[data-settings-section="appearance"]')).not.toBeNull();
    expect(container.querySelector('[data-settings-section="appearance-custom"]')).not.toBeNull();
    expect(container.querySelector('[data-settings-section="appearance-motion"]')).not.toBeNull();
    expect(container.querySelector('[data-theme-grid="true"]')).not.toBeNull();
    expect(container.querySelector('[data-theme-editor="true"]')).not.toBeNull();
    expect(container.querySelector('[data-segment="reduce-motion"]')).not.toBeNull();
  });

  it("the reduce-motion segment writes <html data-reduced-motion> on click", () => {
    const { container } = renderPanel();
    const seg = '[data-segment="reduce-motion"]';
    fireEvent.click(container.querySelector(`${seg} [data-segment-value="on"]`)!);
    expect(document.documentElement.dataset.reducedMotion).toBe("true");
    fireEvent.click(container.querySelector(`${seg} [data-segment-value="off"]`)!);
    expect(document.documentElement.dataset.reducedMotion).toBe("false");
  });

  it("selecting a preset from the panel applies it to the document", () => {
    const { container } = renderPanel();
    fireEvent.click(container.querySelector('[data-theme-select="stream"]')!);
    expect(document.documentElement.dataset.theme).toBe("stream");
  });
});

describe("editor <-> grid wiring inside one panel", () => {
  it("saving from the editor adds a card to the same panel's grid", () => {
    const { container } = renderPanel();
    fireEvent.change(container.querySelector('[data-theme-name="true"]')!, {
      target: { value: "Panel Theme" },
    });
    fireEvent.click(container.querySelector('[data-theme-save="true"]')!);
    expect(getCustomThemes()).toHaveLength(1);
    expect(container.querySelector('[data-theme-card="custom-1"]')).not.toBeNull();
    expect(container.textContent).toContain("Panel Theme");
  });

  it("the grid's edit action loads the definition into the panel's editor", async () => {
    saveCustomTheme(SUNSET);
    const { container } = renderPanel();
    fireEvent.click(container.querySelector('[data-theme-edit="sunset"]')!);
    const name = container.querySelector('[data-theme-name="true"]') as HTMLInputElement;
    await waitFor(() => expect(name.value).toBe("My Sunset"));
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("30");
  });
});

describe("hostile store states stay usable (hostile- samples, DR-1)", () => {
  it("hostile-minimal: an id-only stored theme renders a card and selects without white-screen", () => {
    saveCustomTheme({ id: "hostile-minimal" });
    const { container } = renderPanel();
    expect(container.querySelector('[data-theme-card="hostile-minimal"]')).not.toBeNull();
    expect(container.textContent).toContain(zhCN.settings.appearance.editor_unnamed);
    fireEvent.click(container.querySelector('[data-theme-select="custom:hostile-minimal"]')!);
    expect(document.documentElement.dataset.theme).toBe("warm");
    expect(container.querySelector('[data-settings-section="appearance"]')).not.toBeNull();
  });
});
