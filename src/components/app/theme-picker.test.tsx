import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";
import { ThemePickerView } from "@/components/app/theme-picker";
import type { CustomTheme, ThemePreference } from "@/theme";

// The theme picker's rendered contract (M6 T6.3 A3/A5), under the repo's
// SSR smoke pattern (renderToString — no jsdom in this environment, DR-1):
// the approved card grid renders its previews, names and palette dots from
// the token registry, and hostile custom DTOs (missing fields, wrong types)
// render a usable card instead of throwing. The interaction lanes (select /
// edit / delete routing) are the controller tests in theme.test.ts plus the
// real-DOM screenshot evidence in phases/evidence/m6/t6.3/.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

function render(node: ReactElement): string {
  return renderToString(node);
}

const noop = () => undefined;

function pickerView(
  customThemes: readonly CustomTheme[],
  preference: ThemePreference = "warm",
): string {
  return render(
    createElement(ThemePickerView, {
      preference,
      customThemes,
      onSelect: noop,
      onEditCustom: noop,
      onDeleteCustom: noop,
    }),
  );
}

describe("the built-in card grid (the approved settings-themes shape)", () => {
  it("renders the three presets plus the system follower with their copy", () => {
    const html = pickerView([]);
    for (const id of ["warm", "night", "stream", "system"] as const) {
      expect(html).toContain(`data-theme-card="${id}"`);
      expect(html).toContain(`data-theme-select="${id}"`);
      expect(html).toContain(zhCN.settings.appearance[`preset_${id}_name` as const]);
    }
    expect(html).toContain(zhCN.settings.appearance.preset_warm_desc);
    expect(html).toContain(zhCN.settings.appearance.preset_system_desc);
  });

  it("marks the active card pressed and the others not", () => {
    const html = pickerView([], "night");
    const nightTag = html.slice(
      html.indexOf('data-theme-select="night"') - 200,
      html.indexOf('data-theme-select="night"') + 100,
    );
    expect(nightTag).toContain('aria-pressed="true"');
    const warmAt = html.indexOf('data-theme-select="warm"');
    const warmTag = html.slice(html.lastIndexOf("<button", warmAt), html.indexOf(">", warmAt));
    expect(warmTag).toContain('aria-pressed="false"');
  });

  it("renders layout thumbnails and palette dots from token data, not images", () => {
    const html = pickerView([]);
    expect(html).toContain('data-theme-preview="grid"');
    expect(html).toContain('data-theme-preview="rows"'); // stream's timeline shape
    expect(html).toContain('data-theme-preview="split"'); // the system card
    expect(html).not.toContain("<img");
    // The preview/swatch backgrounds are the registry's oklch values.
    expect(html).toContain("oklch(0.59 0.137 63.2)");
    expect(html).toContain("oklch(0.82 0.14 85)");
  });

  it("renders English copy under en-US (i18n full coverage)", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("en-US");
    try {
      const html = pickerView([]);
      expect(html).toContain(enUS.settings.appearance.preset_warm_name);
      expect(html).toContain(enUS.settings.appearance.preset_system_desc);
    } finally {
      await i18next.changeLanguage("zh-CN");
    }
  });
});

describe("custom cards and their hostile DTOs (hostile- samples, DR-1)", () => {
  const healthy: CustomTheme = {
    schemaVersion: 1,
    id: "sunset",
    name: "My Sunset",
    base: "warm",
    overrides: { accentHue: 30 },
  };

  it("renders a saved custom theme with its name, base hint and actions", () => {
    const html = pickerView([healthy], "custom:sunset");
    expect(html).toContain('data-theme-card="sunset"');
    expect(html).toContain('data-theme-select="custom:sunset"');
    expect(html).toContain("My Sunset");
    expect(html).toContain('data-theme-edit="sunset"');
    expect(html).toContain('data-theme-delete="sunset"');
    expect(html).toContain(
      zhCN.settings.appearance.custom_based_on.replace(
        "{{name}}",
        zhCN.settings.appearance.preset_warm_name,
      ),
    );
  });

  it("hostile-missing-fields: a DTO without name/overrides renders the fallback, not a crash", () => {
    const hostile = { id: "hostile-missing", base: "warm" } as unknown as CustomTheme;
    const html = pickerView([hostile]);
    expect(html).toContain('data-theme-card="hostile-missing"');
    expect(html).toContain(zhCN.settings.appearance.editor_unnamed);
    expect(html).toContain('data-theme-preview="grid"');
  });

  it("hostile-wrong-types: illegal base/hue values still render a usable card", () => {
    const hostile = {
      id: "hostile-types",
      name: "",
      base: "purple",
      overrides: { accentHue: "not-a-number", density: "ultra" },
    } as unknown as CustomTheme;
    const html = pickerView([hostile]);
    expect(html).toContain('data-theme-card="hostile-types"');
    // The illegal base fell back to warm's preview shape.
    expect(html).toContain('data-theme-preview="grid"');
    expect(html).not.toContain("[object Object]");
    expect(html).not.toContain("NaN");
  });

  it("hostile-null-entry: a null DTO in the list does not white-screen the grid", () => {
    // The store sanitizes on the way in; the view still defends the seam.
    const hostile = null as unknown as CustomTheme;
    expect(() => pickerView([hostile])).not.toThrow();
  });
});
