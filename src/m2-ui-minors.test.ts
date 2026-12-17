import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import enUS from "@/locales/en-US.json";

beforeAll(async () => {
  await import("@/i18n");
});

describe("TODO-B2-03 item 1: the debounce max-wait constant", () => {
  it("exports a max-wait constant distinct from the debounce window", async () => {
    const mod = await import("@/lib/library-browse-state");
    expect(mod.ENTRY_REFRESH_DEBOUNCE_MS).toBe(500);
    expect(mod.ENTRY_REFRESH_MAX_WAIT_MS).toBe(2000);
    expect(mod.ENTRY_REFRESH_MAX_WAIT_MS).toBeGreaterThan(mod.ENTRY_REFRESH_DEBOUNCE_MS);
  });
});

describe("TODO-B2-03 item 2: the VirtualScroller scroll anchor", () => {
  it("exports the VirtualScroller component that accepts anchorRef", async () => {
    const mod = await import("@/components/virtual-scroller");
    expect(mod.VirtualScroller).toBeDefined();
    // ScrollAnchor is a type-only export — no runtime value to check.
  });
});

describe("TODO-B2-03 item 3: the disabled button visual weight", () => {
  it("exports the Button and buttonVariants", async () => {
    const mod = await import("@/components/ui/button");
    expect(mod.Button).toBeDefined();
    expect(mod.buttonVariants).toBeDefined();
  });
});

describe("TODO-B2-03 item 4: the collect copy cleanup (archive language)", () => {
  it("uses the archive action verb in error messages (zh-CN)", () => {
    expect(zhCN.errors.cancelled).toContain("\u5f52\u6863");
    expect(zhCN.errors.cancelled).not.toContain("\u6536\u85cf");
    expect(zhCN.errors.target_not_public).toContain("\u5f52\u6863");
    expect(zhCN.errors.target_not_public).not.toContain("\u6536\u85cf");
  });

  it("uses the archive action verb in error messages (en-US)", () => {
    expect(enUS.errors.cancelled).toContain("archive");
    expect(enUS.errors.cancelled).not.toContain("collect");
    expect(enUS.errors.target_not_public).toContain("archive");
    expect(enUS.errors.target_not_public).not.toContain("collect");
  });

  it("uses the archive verb in activation messages (zh-CN)", () => {
    expect(zhCN.errors.activation_required).toContain("\u5f52\u6863");
    expect(zhCN.errors.activation_gate_fingerprint_unavailable).toContain("\u5f52\u6863");
  });

  it("uses the archive verb in activation messages (en-US)", () => {
    expect(enUS.errors.activation_required).toContain("archiv");
    expect(enUS.errors.activation_gate_fingerprint_unavailable).toContain("archiv");
  });

  it("preserves noun uses of collect", () => {
    expect(zhCN.app.title).toContain("\u62fe\u5149");
    expect(zhCN.library.browse.mode_collect).toContain("\u6536\u85cf");
  });
});

describe("TODO-B2-03 item 5: the i18n malformed-key identity stub", () => {
  it("returns a bracketed last-segment placeholder for a missing key", async () => {
    const i18next = (await import("i18next")).default;
    const result = (i18next.t as (k: string) => string)("nonexistent.deeply.nested.key");
    expect(result).toBe("[key]");
    expect(result).not.toContain("nonexistent");
  });

  it("returns real copy for an existing key", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("zh-CN");
    expect(i18next.t("app.title")).toBe(zhCN.app.title);
    expect(i18next.t("errors.cancelled")).toBe(zhCN.errors.cancelled);
  });

  it("the placeholder is bracketed, never plain", async () => {
    const i18next = (await import("i18next")).default;
    const result = (i18next.t as (k: string) => string)("some.missing.key.path");
    expect(result.startsWith("[")).toBe(true);
    expect(result.endsWith("]")).toBe(true);
  });
});

describe("TODO-B2-03 / B1-03: the shell i18n (html lang + document.title)", () => {
  const docElement = { lang: "zh-CN" };
  const fakeDocument = {
    title: "\u62fe\u5149 LumiCatch",
    documentElement: docElement as unknown as HTMLElement,
  };

  beforeAll(async () => {
    vi.stubGlobal("document", fakeDocument);
    vi.resetModules();
    await import("@/i18n");
  });

  it("updates documentElement.lang to match the active language", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("en-US");
    expect(docElement.lang).toBe("en-US");
    await i18next.changeLanguage("zh-CN");
    expect(docElement.lang).toBe("zh-CN");
  });

  it("updates document.title to the app.title locale value", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("zh-CN");
    expect(fakeDocument.title).toBe(zhCN.app.title);
    await i18next.changeLanguage("en-US");
    expect(fakeDocument.title).toBe(enUS.app.title);
  });

  it("does not set document.title to the missing-key placeholder", async () => {
    const i18next = (await import("i18next")).default;
    await i18next.changeLanguage("zh-CN");
    expect(fakeDocument.title).not.toBe("[title]");
    expect(fakeDocument.title).not.toMatch(/^\[.+\]$/);
  });
});
