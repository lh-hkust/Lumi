// @vitest-environment jsdom
import { createElement } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import { ThemeEditor } from "@/components/app/theme-editor";
import { ThemeProvider } from "@/theme-provider";
import {
  deleteCustomTheme,
  getCustomThemes,
  setReduceMotion,
  setTheme,
  type CustomTheme,
} from "@/theme";

// The custom editor's REAL-DOM interaction lane (M7 T7.1, DR-1 closure),
// complementary to the SSR contract in theme-editor.test.tsx: a jsdom mount
// of the LIVE ThemeEditor where slider edits re-derive the preview, the
// import/export/save buttons run their round trips through the theme store,
// and a hostile import file renders the error alert instead of a white
// screen. renderToString cannot fire events or read File.text(); this suite
// owns those paths. The draft helpers stay table-tested in the SSR suite.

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

function renderEditor() {
  return render(
    createElement(ThemeProvider, null, createElement(ThemeEditor, { editingTheme: null })),
  );
}

/** A JSON import file the hidden file lane can read via File.text(). */
function jsonFile(body: string): File {
  return new File([body], "theme.json", { type: "application/json" });
}

const IMPORT_INPUT = '[data-theme-import-input="true"]';

describe("hue sliders re-derive the live preview (the saving engine)", () => {
  it("dragging the accent hue slider updates the readout and the preview primary", () => {
    const { container } = renderEditor();
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("63"); // warm's authored accent
    fireEvent.change(slider, { target: { value: "200" } });
    expect(slider.value).toBe("200");
    expect(container.textContent).toContain("200°");
    const preview = container.querySelector('[data-theme-editor-preview="true"]')!;
    expect(preview.innerHTML).toContain("oklch(0.59 0.137 200)");
  });

  it("the surface hue slider edits independently of the accent", () => {
    const { container } = renderEditor();
    const surface = container.querySelector(
      '[data-theme-slider="surface-hue"]',
    ) as HTMLInputElement;
    fireEvent.change(surface, { target: { value: "300" } });
    expect(surface.value).toBe("300");
    expect(container.textContent).toContain("300°");
    const accent = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(accent.value).toBe("63"); // untouched
  });
});

describe("export / save round trips through the store", () => {
  it("export renders the §3.2 JSON in a readonly textarea and selects it on focus", () => {
    const { container } = renderEditor();
    fireEvent.click(container.querySelector('[data-theme-export="true"]')!);
    const area = container.querySelector('[data-theme-export-json="true"]') as HTMLTextAreaElement;
    expect(area).not.toBeNull();
    expect(area.readOnly).toBe(true);
    const parsed = JSON.parse(area.value) as CustomTheme;
    expect(parsed.schemaVersion).toBe(1);
    expect(parsed.base).toBe("warm");
    expect(parsed.overrides?.accentHue).toBe(63);
    expect(container.textContent).toContain(zhCN.settings.appearance.editor_export_hint);
    // The onFocus select() is a real-DOM behavior SSR cannot exercise.
    fireEvent.focus(area);
    expect(area.selectionStart).toBe(0);
    expect(area.selectionEnd).toBe(area.value.length);
  });

  it("save stores the named theme, shows the saved face and switches to update", () => {
    const { container } = renderEditor();
    const name = container.querySelector('[data-theme-name="true"]') as HTMLInputElement;
    fireEvent.change(name, { target: { value: "My Theme" } });
    fireEvent.click(container.querySelector('[data-theme-save="true"]')!);
    const stored = getCustomThemes();
    expect(stored).toHaveLength(1);
    expect(stored[0].name).toBe("My Theme");
    expect(container.textContent).toContain(zhCN.settings.appearance.editor_saved);
    expect(container.querySelector('[data-theme-save="true"]')!.textContent).toContain(
      zhCN.settings.appearance.editor_update,
    );
  });

  it("new resets the draft back to the warm preset", () => {
    const { container } = renderEditor();
    fireEvent.change(container.querySelector('[data-theme-slider="accent-hue"]')!, {
      target: { value: "200" },
    });
    fireEvent.click(container.querySelector('[data-theme-new="true"]')!);
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("63");
  });

  it("delete-current removes the saved theme and resets the draft", () => {
    const { container } = renderEditor();
    fireEvent.click(container.querySelector('[data-theme-save="true"]')!);
    expect(getCustomThemes()).toHaveLength(1);
    fireEvent.click(container.querySelector('[data-theme-delete-current="true"]')!);
    expect(getCustomThemes()).toHaveLength(0);
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("63");
  });
});

describe("the import lane (button -> hidden file input -> store)", () => {
  it("the import button opens the hidden file input", () => {
    const { container } = renderEditor();
    const input = container.querySelector(IMPORT_INPUT) as HTMLInputElement;
    const clickSpy = vi.spyOn(input, "click");
    fireEvent.click(container.querySelector('[data-theme-import="true"]')!);
    expect(clickSpy).toHaveBeenCalledTimes(1);
  });

  it("importing a valid JSON file loads the draft and shows the imported face", async () => {
    const theme: CustomTheme = {
      schemaVersion: 1,
      id: "imported-1",
      name: "Imported",
      base: "night",
      overrides: { accentHue: 120 },
    };
    const { container, findByText } = renderEditor();
    fireEvent.change(container.querySelector(IMPORT_INPUT)!, {
      target: { files: [jsonFile(JSON.stringify(theme))] },
    });
    await findByText(zhCN.settings.appearance.editor_imported);
    const name = container.querySelector('[data-theme-name="true"]') as HTMLInputElement;
    expect(name.value).toBe("Imported");
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("120");
  });
});

describe("hostile import files render the alert, not a white screen (hostile-, DR-1)", () => {
  it("hostile-corrupt-json: malformed JSON surfaces role=alert and keeps the controls", async () => {
    const { container, findByRole } = renderEditor();
    fireEvent.change(container.querySelector(IMPORT_INPUT)!, {
      target: { files: [jsonFile("{not valid json")] },
    });
    const alert = await findByRole("alert");
    expect(alert.textContent).toBe(zhCN.settings.appearance.editor_import_error);
    expect(alert.getAttribute("data-theme-editor-status")).toBe("error");
    expect(container.querySelector('[data-theme-save="true"]')).not.toBeNull();
  });

  it("hostile-non-object: a scalar JSON payload is refused with the alert", async () => {
    const { findByRole } = renderEditor();
    fireEvent.change(document.querySelector(IMPORT_INPUT)!, {
      target: { files: [jsonFile("42")] },
    });
    const alert = await findByRole("alert");
    expect(alert.textContent).toBe(zhCN.settings.appearance.editor_import_error);
  });

  it("hostile-dirty-fields: dirty overrides sanitize into a usable imported theme", async () => {
    const dirty = {
      schemaVersion: 1,
      id: "dirty-1",
      name: "Dirty",
      base: "warm",
      overrides: { accentHue: 9999, tokens: { "--background": "url(evil)" } },
    };
    const { container, findByText } = renderEditor();
    fireEvent.change(container.querySelector(IMPORT_INPUT)!, {
      target: { files: [jsonFile(JSON.stringify(dirty))] },
    });
    await findByText(zhCN.settings.appearance.editor_imported);
    const slider = container.querySelector('[data-theme-slider="accent-hue"]') as HTMLInputElement;
    expect(slider.value).toBe("279"); // 9999 wrapped into [0,360)
    expect(container.innerHTML).not.toContain("url(evil)");
  });
});
