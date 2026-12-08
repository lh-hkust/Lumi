import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";

// The i18n gate regression for UX-R1-01 (T U.3 batch A, U3A-A1/A2): in
// DEV builds src/i18n.ts injects the dev-only fixture platform display
// name through addResourceBundle. The injection must deep-merge into the
// static locale resources — without `deep=true` the injected `library`
// object replaces the whole static `library.*` copy tree, and every
// `library.*` key renders as its raw key (the P0: the home page showed
// `library.empty.title` instead of its copy).
//
// Vitest resolves `import.meta.env.DEV` to true (the production bundle
// tree-shakes this branch away), so importing @/i18n here initializes
// exactly the vulnerable DEV path — the same one the audit probed live.

beforeAll(async () => {
  // Importing @/i18n runs its top-level side effects: the synchronous
  // i18next init over the bundled locale resources, then the DEV-only
  // fixture injection. Vitest isolates each test file, so this suite
  // observes a freshly initialized i18next singleton.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("U3A-A1/A2: the DEV-only fixture injection deep-merges into the library copy tree", () => {
  it("covers the DEV-only injection path (import.meta.env.DEV is true under vitest)", () => {
    // Precondition guard: this suite pins the DEV injection path. If vitest
    // ever resolves DEV=false here, the suite would stop covering that path
    // and pass vacuously — fail loudly instead (the phase package calls
    // that a blocker, not a pass).
    expect(import.meta.env.DEV).toBe(true);
  });

  it("resolves the static library keys to real copy, not raw keys (zh-CN)", async () => {
    const i18next = (await import("i18next")).default;
    // The P0's literal symptom was t() echoing the key back. Pin the home
    // page's empty-state title, the smart-bar placeholder, and a static
    // platform display name against the shipped resources.
    expect(i18next.t("library.empty.title")).toBe(zhCN.library.empty.title);
    expect(i18next.t("library.bar.placeholder")).toBe(zhCN.library.bar.placeholder);
    expect(i18next.t("library.browse.platform.douyin")).toBe(zhCN.library.browse.platform.douyin);
  });

  it("keeps the whole static library subtree in the zh-CN store (13 keys, not just browse)", async () => {
    const i18next = (await import("i18next")).default;
    const library = i18next.getResourceBundle("zh-CN", "translation")?.library;
    // The shallow merge left exactly one key (`browse`); the static tree
    // carries 13. The count gate first, then every key pinned by name so a
    // future partial clobber fails by name, not by luck.
    expect(library).toBeDefined();
    expect(Object.keys(library!).length).toBeGreaterThan(1);
    expect(Object.keys(library!)).toEqual(
      expect.arrayContaining([
        "recent",
        "bar",
        "type",
        "preview",
        "drawer",
        "batch",
        "run",
        "empty",
        "browse",
        "toast",
        "details",
        "restore",
        "verify",
      ]),
    );
  });

  it("still lands the dev-only fixture display name alongside the static platforms", async () => {
    const i18next = (await import("i18next")).default;
    // The injection's purpose: the fixture platform's display name is
    // dev-only, so its string stays out of the production bundle. The
    // deep merge must still place that one key next to the static
    // platform names (fixture-dependent tests keep working — U3A-A3).
    // The fixture key has no compile-time type (it exists only as a
    // DEV runtime injection), so it is asserted against the resource
    // store — the exact data `t()` resolves from.
    expect(
      i18next.getResourceBundle("zh-CN", "translation")?.library?.browse?.platform,
    ).toMatchObject({ ...zhCN.library.browse.platform, fixture: "fixture" });
  });

  it("keeps the same invariants for en-US (both locales were clobbered)", async () => {
    const i18next = (await import("i18next")).default;
    // Store-level assertions so the suite's active language stays zh-CN
    // for the t() tests above.
    const library = i18next.getResourceBundle("en-US", "translation")?.library;
    expect(library).toBeDefined();
    expect(Object.keys(library!).length).toBeGreaterThan(1);
    expect(Object.keys(library!)).toEqual(
      expect.arrayContaining([
        "recent",
        "bar",
        "type",
        "preview",
        "drawer",
        "batch",
        "run",
        "empty",
        "browse",
        "toast",
        "details",
        "restore",
        "verify",
      ]),
    );
    expect(library).toMatchObject({
      empty: { title: enUS.library.empty.title },
      bar: { placeholder: enUS.library.bar.placeholder },
      browse: {
        platform: {
          douyin: enUS.library.browse.platform.douyin,
          fixture: "fixture",
        },
      },
    });
  });
});
