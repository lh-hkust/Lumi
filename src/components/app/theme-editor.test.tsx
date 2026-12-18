import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";
import {
  RADIUS_TIERS,
  ThemeEditorView,
  draftFromPreset,
  draftFromTheme,
  draftToTheme,
  type ThemeEditorDraft,
  type ThemeEditorViewProps,
} from "@/components/app/theme-editor";
import type { CustomTheme } from "@/theme";

// The custom editor's rendered contract (M6 T6.3 A2/A3/A5), under the
// repo's SSR smoke pattern (renderToString — no jsdom, DR-1): the editor
// renders its segments/sliders/actions for a given draft, hostile drafts
// (missing fields, wrong types, NaN hues) fall back instead of throwing,
// and the import-error / export faces render their copy. The interaction
// lanes (slider edits, import/export/save round trips) are the controller
// tests in theme.test.ts / theme-derive.test.ts plus the real-DOM
// screenshot evidence in phases/evidence/m6/t6.3/.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

const noop = () => undefined;

function editorProps(overrides: Partial<ThemeEditorViewProps> = {}): ThemeEditorViewProps {
  return {
    draft: draftFromPreset("warm"),
    status: null,
    exportText: null,
    fileInputRef: { current: null },
    onBase: noop,
    onMode: noop,
    onAccentHue: noop,
    onSurfaceHue: noop,
    onRadius: noop,
    onDensity: noop,
    onName: noop,
    onImportClick: noop,
    onImportFile: noop,
    onExport: noop,
    onSave: noop,
    onNew: noop,
    onDelete: noop,
    ...overrides,
  };
}

function renderEditor(overrides: Partial<ThemeEditorViewProps> = {}): string {
  return renderToString(createElement(ThemeEditorView, editorProps(overrides)));
}

describe("the editor's control face (the approved mockup's editor block)", () => {
  it("renders base/mode segments, both hue sliders, radius/density tiers and actions", () => {
    const html = renderEditor();
    expect(html).toContain('data-theme-editor="true"');
    expect(html).toContain('data-segment="base"');
    expect(html).toContain('data-segment="mode"');
    expect(html).toContain('data-segment="radius"');
    expect(html).toContain('data-segment="density"');
    expect(html).toContain('data-theme-slider="accent-hue"');
    expect(html).toContain('data-theme-slider="surface-hue"');
    expect(html).toContain('data-theme-import="true"');
    expect(html).toContain('data-theme-export="true"');
    expect(html).toContain('data-theme-save="true"');
    expect(html).toContain('data-theme-import-input="true"');
    for (const key of [
      "editor_base",
      "editor_accent_hue",
      "editor_surface_hue",
      "editor_radius",
      "editor_density",
    ] as const) {
      expect(html).toContain(zhCN.settings.appearance[key]);
    }
  });

  it("initializes the sliders from the warm preset's authored hues (63 / 85)", () => {
    const html = renderEditor();
    const accentAt = html.indexOf('data-theme-slider="accent-hue"');
    const accentTag = html.slice(html.lastIndexOf("<input", accentAt), html.indexOf(">", accentAt));
    expect(accentTag).toContain('value="63"');
    const surfaceAt = html.indexOf('data-theme-slider="surface-hue"');
    const surfaceTag = html.slice(
      html.lastIndexOf("<input", surfaceAt),
      html.indexOf(">", surfaceAt),
    );
    expect(surfaceTag).toContain('value="85"');
    expect(html).toContain("63°");
    expect(html).toContain("85°");
  });

  it("renders the live derivation preview — the same engine saving applies", () => {
    const html = renderEditor();
    expect(html).toContain('data-theme-editor-preview="true"');
    expect(html).toContain('data-theme-preview="grid"');
    // The draft hue is the slider integer (63), so the preview primary carries it.
    expect(html).toContain("oklch(0.59 0.137 63)");
  });

  it("a dark-mode draft previews the cross-mode derivation (guard included)", () => {
    const draft = { ...draftFromPreset("warm"), mode: "dark" as const };
    const html = renderEditor({ draft });
    // warm+dark lifts the primary to L 0.61 (the pinned worked example).
    expect(html).toContain("oklch(0.61 0.137 63)");
    expect(html).toContain("oklch(0.17 0.02 85)");
  });

  it("renders English copy under en-US (i18n full coverage)", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("en-US");
    try {
      const html = renderEditor();
      expect(html).toContain(enUS.settings.appearance.editor_base);
      expect(html).toContain(enUS.settings.appearance.editor_save);
      expect(html).toContain(enUS.settings.appearance.editor_accent_hue);
    } finally {
      await i18next.changeLanguage("zh-CN");
    }
  });
});

describe("hostile drafts and faces (hostile- samples, DR-1)", () => {
  it("hostile-draft: wrong-typed fields fall back, the editor still renders", () => {
    const hostile = {
      id: null,
      name: 42,
      base: "purple",
      mode: "sepia",
      accentHue: Number.NaN,
      surfaceHue: "eighty",
      radius: null,
      density: "ultra",
    } as unknown as ThemeEditorDraft;
    let html = "";
    expect(() => {
      html = renderEditor({ draft: hostile });
    }).not.toThrow();
    expect(html).toContain('data-theme-editor="true"');
    expect(html).toContain('data-theme-editor-preview="true"');
    expect(html).not.toContain("NaN");
    expect(html).not.toContain("[object Object]");
    // The illegal base fell back to warm; the NaN hue clamped to 0.
    const accentAt = html.indexOf('data-theme-slider="accent-hue"');
    const accentTag = html.slice(html.lastIndexOf("<input", accentAt), html.indexOf(">", accentAt));
    expect(accentTag).toContain('value="0"');
  });

  it("hostile-import-error: the error face renders an alert, not a white screen", () => {
    const html = renderEditor({ status: { kind: "error" } });
    expect(html).toContain('data-theme-editor-status="error"');
    expect(html).toContain('role="alert"');
    expect(html).toContain(zhCN.settings.appearance.editor_import_error);
    // The controls survive beside the error.
    expect(html).toContain('data-theme-save="true"');
  });

  it("the saved/imported faces render their status copy", () => {
    expect(renderEditor({ status: { kind: "saved" } })).toContain(
      zhCN.settings.appearance.editor_saved,
    );
    expect(renderEditor({ status: { kind: "imported" } })).toContain(
      zhCN.settings.appearance.editor_imported,
    );
  });

  it("the export face shows the §3.2 JSON in a readonly textarea", () => {
    const theme = draftToTheme(draftFromPreset("night"), "custom-export");
    const text = JSON.stringify(theme, null, 2);
    const html = renderEditor({ exportText: text, status: { kind: "exported" } });
    expect(html).toContain('data-theme-export-json="true"');
    expect(html).toContain('readOnly=""');
    expect(html).toContain(zhCN.settings.appearance.editor_export_hint);
    // The JSON's schema markers survive HTML escaping.
    expect(html).toContain("schemaVersion");
    expect(html).toContain("custom-export");
  });
});

describe("the draft helpers (the editor's controller seam)", () => {
  it("draftFromPreset initializes from each preset's authored values", () => {
    expect(draftFromPreset("warm")).toMatchObject({
      base: "warm",
      mode: "light",
      accentHue: 63,
      surfaceHue: 85,
      radius: "0.625rem",
      density: "comfortable",
    });
    expect(draftFromPreset("night")).toMatchObject({
      base: "night",
      mode: "dark",
      accentHue: 85,
      surfaceHue: 265,
      radius: "0.75rem",
      density: "spacious",
    });
    expect(draftFromPreset("stream")).toMatchObject({
      base: "stream",
      mode: "light",
      accentHue: 190,
      surfaceHue: 200,
      radius: "0.5rem",
      density: "compact",
    });
  });

  it("draftFromTheme loads a partial definition with preset fallbacks", () => {
    const partial = {
      schemaVersion: 1,
      id: "p",
      name: "P",
      base: "night",
      overrides: { accentHue: 300 },
    } as CustomTheme;
    const draft = draftFromTheme(partial);
    expect(draft.accentHue).toBe(300);
    expect(draft.mode).toBe("dark"); // night's mode
    expect(draft.radius).toBe("0.75rem"); // night's authored radius
    expect(draft.density).toBe("spacious");
  });

  it("draftFromTheme survives a hostile definition (missing overrides/base)", () => {
    const hostile = { id: "h" } as unknown as CustomTheme;
    const draft = draftFromTheme(hostile);
    expect(draft.base).toBe("warm");
    expect(draft.mode).toBe("light");
    expect(Number.isFinite(draft.accentHue)).toBe(true);
  });

  it("draftToTheme emits the §3.2 shape; radius tiers stay inside the clamp", () => {
    const draft = draftFromPreset("warm");
    const theme = draftToTheme(draft, "custom-1");
    expect(theme).toEqual({
      schemaVersion: 1,
      id: "custom-1",
      name: "",
      base: "warm",
      overrides: {
        mode: "light",
        accentHue: 63,
        surfaceHue: 85,
        radius: "0.625rem",
        density: "comfortable",
      },
    });
    for (const tier of RADIUS_TIERS) {
      const value = Number.parseFloat(tier.value);
      expect(value).toBeGreaterThanOrEqual(0.25);
      expect(value).toBeLessThanOrEqual(1.5);
    }
  });
});
