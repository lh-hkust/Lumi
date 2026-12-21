import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import { GuideSection } from "@/components/settings-sections";
import { settingsSectionOrder } from "@/pages/settings-page";

// The settings section list's variant gate (Phase 6 T 6.1, the D3
// mapping): the desktop list is the unchanged nine sections (PC zero
// regression), the mobile build appends the demoted tasks entry whose
// guidance section links /tasks — the task center's second-level home
// beside the add view's toast link.

const DESKTOP_NINE = [
  "general",
  "appearance",
  "download",
  "content",
  "account",
  "schedules",
  "notifications",
  "logs",
  "about",
] as const;

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("settingsSectionOrder (the variant gate)", () => {
  it("desktop: the unchanged nine sections, no tasks entry", () => {
    const order = settingsSectionOrder("desktop");
    expect([...order]).toEqual([...DESKTOP_NINE]);
    expect(order).not.toContain("tasks");
  });

  it("mobile: the same nine plus the demoted tasks entry, appended last", () => {
    const order = settingsSectionOrder("mobile");
    expect([...order]).toEqual([...DESKTOP_NINE, "tasks"]);
  });
});

describe("the tasks guidance section (the mobile second-level entry)", () => {
  it("renders the description and the /tasks link (the D3 demotion's home)", () => {
    const html = renderToString(
      createElement(MemoryRouter, null, createElement(GuideSection, { id: "tasks" })),
    );
    expect(html).toContain('data-settings-guide-link="tasks"');
    expect(html).toContain('href="/tasks"');
    expect(html).toContain(zhCN.settings.tasks.description);
    expect(html).toContain(zhCN.settings.tasks.open);
  });

  it("carries the section card frame and label (no fake controls — the guidance rule)", () => {
    const html = renderToString(
      createElement(MemoryRouter, null, createElement(GuideSection, { id: "tasks" })),
    );
    expect(html).toContain('data-settings-section="tasks"');
    expect(html).toContain(zhCN.settings.sections.tasks);
  });
});
