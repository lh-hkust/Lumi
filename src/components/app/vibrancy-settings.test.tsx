import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";
import { AppearanceSections, VibrancyField } from "@/components/settings-sections";
import { SettingsPage } from "@/pages/settings-page";
import { ThemeProvider } from "@/theme-provider";
import { applyVibrancyState, setVibrancyEnabled } from "@/theme";

// The vibrancy card's mount contract (M7 T7.3 A6), SSR smoke pattern (DR-1,
// the appearance-settings.test.tsx paradigm): the appearance panel's fourth
// card renders the binary toggle + the material-state hint, both locales
// carry the copy, and a degraded state is visible instead of silent. The
// material machine itself is table-tested in Rust (ui/vibrancy.rs).

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

afterEach(async () => {
  // The module mirrors are shared state — leave the defaults for the next test.
  await setVibrancyEnabled(true);
  applyVibrancyState({ state: "css", reason: null });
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

describe("the vibrancy card (appearance panel's fourth card)", () => {
  it("renders the toggle, the hint and the state line with zh-CN copy", () => {
    const html = render(createElement(AppearanceSections));
    expect(html).toContain('data-settings-section="appearance-vibrancy"');
    expect(html).toContain(zhCN.settings.appearance.vibrancy_title);
    expect(html).toContain(zhCN.settings.appearance.vibrancy_label);
    expect(html).toContain(zhCN.settings.appearance.vibrancy_hint);
    expect(html).toContain('id="vibrancy-enabled"');
    // The default mirror is on + css (no bridge in SSR): the switch is
    // checked and the hint reports the CSS fallback lane.
    expect(html).toContain('aria-checked="true"');
    expect(html).toContain('data-vibrancy-state="css"');
    expect(html).toContain(zhCN.settings.appearance.vibrancy_state_css);
  });

  it("the settings page mounts the card under ?section=appearance", () => {
    const html = render(createElement(SettingsPage));
    expect(html).toContain('data-settings-section="appearance-vibrancy"');
    expect(html).toContain(zhCN.settings.appearance.vibrancy_title);
  });

  it("renders English copy under en-US (i18n full coverage)", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("en-US");
    try {
      const html = render(createElement(AppearanceSections));
      expect(html).toContain(enUS.settings.appearance.vibrancy_title);
      expect(html).toContain(enUS.settings.appearance.vibrancy_label);
      expect(html).toContain(enUS.settings.appearance.vibrancy_state_css);
    } finally {
      await i18next.changeLanguage("zh-CN");
    }
  });
});

describe("the state hint reports every material lane (hostile-state visibility)", () => {
  it("a native report shows the native line", () => {
    applyVibrancyState({ state: "native", reason: null });
    const html = render(createElement(VibrancyField));
    expect(html).toContain('data-vibrancy-state="native"');
    expect(html).toContain(zhCN.settings.appearance.vibrancy_state_native);
  });

  it("an opaque report (reduced-transparency) shows the opaque line", () => {
    applyVibrancyState({ state: "opaque", reason: "reduced-transparency" });
    const html = render(createElement(VibrancyField));
    expect(html).toContain('data-vibrancy-state="opaque"');
    expect(html).toContain(zhCN.settings.appearance.vibrancy_state_opaque);
  });

  it("the off toggle renders unchecked", async () => {
    await setVibrancyEnabled(false);
    const html = render(createElement(VibrancyField));
    expect(html).toContain('aria-checked="false"');
  });
});