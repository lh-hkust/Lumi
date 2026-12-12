import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";

import { UpdateBanner, updateBannerView } from "@/components/update-banner";
import { NO_UPDATE, normalizeUpdateCheck, type UpdateCheck } from "@/lib/update";
import { ThemeProvider } from "@/theme-provider";

// T 4.5 / FR-SH-06: the update banner's rendered contract under the
// repo's SSR smoke pattern (renderToString against the real locale
// resources) — the same way `activation-panel.test.tsx` pins the
// activation entry. The IPC normalizers are table-tested in
// `src/lib/update.test.ts`; these pin what the user sees for a given
// state: the normal path (available → downloading → ready), the
// refusals (a bad signature, jobs active), and the hostile ones (a
// broken payload, an unknown code) — none of which may leave the
// banner claiming an update it cannot read.

const available: UpdateCheck = {
  status: "available",
  version: "0.6.0",
  notes: "T 4.5 mock beta release",
};

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

function render(node: ReactElement): string {
  return renderToString(
    createElement(
      ThemeProvider,
      null,
      createElement(MemoryRouter, { initialEntries: ["/"] }, node),
    ),
  );
}

/** The full opening tag of the element carrying `attribute`'s value. */
function tagOf(html: string, attribute: string): string {
  const match = html.match(new RegExp(`<[^>]*${attribute}="[^"]*"[^>]*>`));
  return match ? match[0] : "";
}

// --- the view state machine (pure) ----------------------------------------

describe("updateBannerView", () => {
  const base = {
    check: null,
    downloading: false,
    ready: null,
    refusal: null,
  } as const;

  it("answers null while the check is pending and idle when quiet", () => {
    expect(updateBannerView({ ...base, check: null })).toBe(null);
    expect(updateBannerView({ ...base, check: NO_UPDATE })).toBe("idle");
    expect(
      updateBannerView({ ...base, check: { status: "no_channel", version: null, notes: null } }),
    ).toBe("idle");
  });

  it("answers available only for an available check", () => {
    expect(updateBannerView({ ...base, check: available })).toBe("available");
  });

  it("downloading and ready take precedence over an available check", () => {
    expect(updateBannerView({ ...base, check: available, downloading: true })).toBe("downloading");
    expect(updateBannerView({ ...base, check: available, ready: available })).toBe("ready");
  });

  it("a refusal takes precedence over everything but downloading", () => {
    expect(
      updateBannerView({ ...base, check: available, refusal: "update_bad_signature" }),
    ).toBe("refused");
    expect(
      updateBannerView({ ...base, ready: available, refusal: "update_jobs_active" }),
    ).toBe("refused");
    expect(
      updateBannerView({ ...base, downloading: true, refusal: "update_bad_signature" }),
    ).toBe("downloading");
  });
});

// --- the normalizer's hostile inputs (pure) --------------------------------

describe("normalizeUpdateCheck", () => {
  it("keeps a genuine payload", () => {
    expect(normalizeUpdateCheck({ status: "available", version: "1.2.3", notes: "n" })).toEqual({
      status: "available",
      version: "1.2.3",
      notes: "n",
    });
    expect(normalizeUpdateCheck({ status: "up_to_date" })).toEqual(NO_UPDATE);
  });

  it("collapses hostile payloads to the quiet answer", () => {
    for (const hostile of [
      null,
      undefined,
      "available",
      42,
      {},
      { status: "weird" },
      { status: "available", version: 42 },
      { status: "available", notes: 42 },
    ]) {
      expect(normalizeUpdateCheck(hostile)).toEqual(NO_UPDATE);
    }
  });
});

// --- the banner's rendered contract ----------------------------------------

describe("UpdateBanner (rendered)", () => {
  it("renders nothing while quiet (null, up to date, no channel)", async () => {
    expect(render(createElement(UpdateBanner, { initialCheck: null }))).toBe("");
    expect(
      render(createElement(UpdateBanner, { initialCheck: NO_UPDATE })),
    ).not.toContain("data-update-banner");
    expect(
      render(
        createElement(UpdateBanner, {
          initialCheck: { status: "no_channel", version: null, notes: null },
        }),
      ),
    ).not.toContain("data-update-banner");
  });

  it("states the version with a download action when an update is available", () => {
    const html = render(
      createElement(UpdateBanner, {
        initialCheck: available,
        // The shell's own mount check would race the injected one —
        // pin the outcome by answering the same check.
        checkImpl: () => Promise.resolve(available),
      }),
    );
    expect(html).toContain(zhCN.update.banner.available.replace("{{version}}", "0.6.0"));
    expect(html).toContain(zhCN.update.banner.download);
    expect(html).toContain('data-update-download="true"');
  });

  it("shows the downloading state without actions", () => {
    const html = render(createElement(UpdateBanner, { initialDownloading: true }));
    expect(html).toContain(zhCN.update.banner.downloading);
    expect(tagOf(html, "data-update-banner")).toContain('data-update-banner="downloading"');
    // No action attributes — the download state has no buttons.
    expect(html).not.toContain('data-update-download="true"');
    expect(html).not.toContain('data-update-install="true"');
    expect(html).not.toContain('data-update-force="true"');
  });

  it("offers the install action when a verified package is held", () => {
    const html = render(
      createElement(UpdateBanner, {
        initialCheck: available,
        initialReady: available,
        checkImpl: () => Promise.resolve(available),
      }),
    );
    expect(html).toContain(zhCN.update.banner.install);
    expect(html).toContain('data-update-install="true"');
  });

  it("renders the bad-signature refusal sentence and no install action", () => {
    const html = render(
      createElement(UpdateBanner, {
        initialCheck: available,
        initialRefusal: "update_bad_signature",
        checkImpl: () => Promise.resolve(available),
      }),
    );
    expect(html).toContain(zhCN.errors.update_bad_signature);
    expect(html).toContain('data-update-refused="update_bad_signature"');
    expect(html).not.toContain("data-update-install");
    // The install-anyway action is for the jobs refusal alone.
    expect(html).not.toContain("data-update-force");
  });

  it("renders the jobs-active refusal with the install-anyway action", () => {
    const html = render(
      createElement(UpdateBanner, {
        initialCheck: available,
        initialRefusal: "update_jobs_active",
        checkImpl: () => Promise.resolve(available),
      }),
    );
    expect(html).toContain(zhCN.errors.update_jobs_active);
    expect(html).toContain(zhCN.update.banner.install_anyway);
    expect(html).toContain('data-update-force="true"');
  });

  it("renders an unknown refusal without crashing (hostile code)", () => {
    const html = render(
      createElement(UpdateBanner, {
        initialCheck: available,
        initialRefusal: "unknown",
        checkImpl: () => Promise.resolve(available),
      }),
    );
    expect(html).toContain('data-update-refused="unknown"');
    // The unknown code falls back to the network sentence — never a
    // blank banner.
    expect(html).toContain(zhCN.errors.network);
  });

  it("the English resources carry the same keys (bilingual parity)", () => {
    expect(enUS.update.banner.available).toContain("{{version}}");
    expect(enUS.update.banner.install_anyway).toBeTruthy();
    expect(enUS.errors.update_bad_signature).toBeTruthy();
    expect(enUS.errors.update_jobs_active).toBeTruthy();
  });
});
