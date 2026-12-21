import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";
import { AppearanceSections, ReduceMotionField } from "@/components/settings-sections";
import { SettingsPage } from "@/pages/settings-page";
import { ThemeProvider } from "@/theme-provider";
import { deleteCustomTheme, getCustomThemes, saveCustomTheme } from "@/theme";

// The appearance panel's mount contract (M6 T6.3 A3/A5), SSR smoke pattern
// (DR-1): the settings page's ninth section renders the three appearance
// cards (preset grid / custom editor / motion), the navigation lists it,
// and a hostile custom store does not white-screen the panel. The store
// lanes themselves are table-tested in theme.test.ts.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

afterEach(() => {
  // The module store is shared state — leave it empty for the next test.
  for (const theme of getCustomThemes()) deleteCustomTheme(theme.id);
});

function render(node: ReactElement, url = "/settings?section=appearance"): string {
  return renderToString(
    createElement(
      ThemeProvider,
      null,
      createElement(MemoryRouter, { initialEntries: [url] }, node),
    ),
  );
}

describe("the appearance panel (three cards in the mockup's order)", () => {
  it("renders the preset grid, the custom editor and the motion card", () => {
    const html = render(createElement(AppearanceSections));
    expect(html).toContain('data-settings-section="appearance"');
    expect(html).toContain('data-settings-section="appearance-custom"');
    expect(html).toContain('data-settings-section="appearance-motion"');
    expect(html).toContain(zhCN.settings.appearance.presets_title);
    expect(html).toContain(zhCN.settings.appearance.custom_title);
    expect(html).toContain(zhCN.settings.appearance.motion_title);
    expect(html).toContain('data-theme-grid="true"');
    expect(html).toContain('data-theme-editor="true"');
    expect(html).toContain('data-segment="reduce-motion"');
  });

  it("the motion field offers the three channels with their copy", () => {
    const html = render(createElement(ReduceMotionField));
    for (const option of ["system", "on", "off"] as const) {
      expect(html).toContain(`data-segment-value="${option}"`);
      expect(html).toContain(zhCN.settings.appearance[`motion_option_${option}` as const]);
    }
    expect(html).toContain(zhCN.settings.appearance.motion_label);
  });

  it("the settings page mounts the panel at ?section=appearance and lists it in the nav", () => {
    const html = render(createElement(SettingsPage));
    expect(html).toContain('data-settings-section="appearance"');
    expect(html).toContain(zhCN.settings.sections.appearance);
    // The navigation still lists every DESKTOP section on every panel
    // (settings.sections.tasks is the mobile-only entry — T 6.1's D3
    // demotion; settings-sections-t61.test.tsx pins that lane).
    const desktopSectionLabels = (
      ["general", "appearance", "download", "content", "account", "schedules", "notifications", "logs", "about"] as const
    ).map((id) => zhCN.settings.sections[id]);
    for (const label of desktopSectionLabels) {
      expect(html).toContain(label);
    }
  });

  it("the general panel no longer carries the retired theme select", () => {
    const html = render(createElement(SettingsPage), "/settings?section=general");
    expect(html).not.toContain('id="settings-theme"');
    expect(html).toContain('id="settings-language"');
  });

  it("renders English copy under en-US (i18n full coverage)", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("en-US");
    try {
      const html = render(createElement(AppearanceSections));
      expect(html).toContain(enUS.settings.appearance.presets_title);
      expect(html).toContain(enUS.settings.appearance.motion_title);
      expect(html).toContain(enUS.settings.appearance.editor_save);
    } finally {
      await i18next.changeLanguage("zh-CN");
    }
  });
});

describe("hostile store states (hostile- samples, DR-1)", () => {
  it("hostile-store: a sanitized-but-minimal custom theme renders its card, not a crash", () => {
    // saveCustomTheme sanitizes on the way in; the minimal legal shape is
    // an id-only definition (base warm, no overrides).
    saveCustomTheme({ id: "hostile-minimal" });
    const html = render(createElement(AppearanceSections));
    expect(html).toContain('data-theme-card="hostile-minimal"');
    expect(html).toContain(zhCN.settings.appearance.editor_unnamed);
    expect(html).toContain('data-settings-section="appearance"');
  });

  it("hostile-store: dirty overrides are sanitized before they reach the grid", () => {
    saveCustomTheme({
      id: "hostile-dirty",
      name: "Dirty",
      base: "warm",
      overrides: {
        accentHue: 9999,
        tokens: { "--background": "url(evil)", "--love": "#f00" },
      },
    });
    const html = render(createElement(AppearanceSections));
    expect(html).toContain('data-theme-card="hostile-dirty"');
    expect(html).not.toContain("url(evil)");
    expect(html).toContain("#f00");
  });
});
