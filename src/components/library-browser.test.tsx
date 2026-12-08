import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import { EmptyLibraryGuidance } from "@/components/library-browser";
import { emptyPasteClick } from "@/lib/library-browse-state";

// The component test suite for T U.6 (UX-R1-13, U6S-A1/A2): the
// first-run empty library's direct action — the paste button's two
// forms (default / sample) and its fill-and-focus dispatch, rendered
// with the repo's SSR smoke pattern (renderToString — no jsdom in this
// environment) against the real zh-CN resources.
//
// The guidance is mounted directly through its props (the accounts-page
// precedent's sub-component render): the sample link arrives as a prop
// because the once-only resolution lives in LibraryBrowser's mount
// effect — an effect that never runs server-side, which is precisely
// the first-run face of "the IPC seam answers null" (production and
// plain dev lanes). The click dispatch runs through the pure seam
// (`emptyPasteClick`) — the U5D precedent's shape: the pure seam is
// table-tested here, the button's onClick wiring is H1's live pass.

// A stand-in URL for the sample lane's answer: any non-empty string the
// component merely forwards — the real link only ever comes from the
// IPC and never enters this repo's TS sources.
const SAMPLE_URL = "https://sample-lane.test/video";

beforeAll(async () => {
  // Importing @/i18n initializes the shared i18next singleton (the
  // guidance's useTranslation runs against it); the copy assertions run
  // against the shipped zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders the guidance with the given sample-lane answer. */
function renderGuidance(sampleUrl: string | null): string {
  return renderToString(
    createElement(EmptyLibraryGuidance, {
      onRestore: () => undefined,
      onSmartBarFocus: () => undefined,
      onSmartBarFill: () => undefined,
      sampleUrl,
    }),
  );
}

describe("U6S-A1: the empty library renders the direct paste button (default form)", () => {
  it("renders the paste-first label with its data hook (the main journey's direct entry)", () => {
    const html = renderGuidance(null);
    // The locale resource itself, so the assertion and the UI stay in
    // lockstep.
    expect(html).toContain(zhCN.library.empty.paste_first);
    // The seam answering null (production / plain dev): the sample
    // form's copy must NOT appear.
    expect(html).not.toContain(zhCN.library.empty.try_sample);
    expect(html).toContain("data-empty-paste-entry");
  });

  it("keeps the J6 restore entry untouched beside the new direct action", () => {
    const html = renderGuidance(null);
    expect(html).toContain(zhCN.library.browse.empty.restore);
    expect(html).toContain(zhCN.library.browse.empty.restore_hint);
    expect(html).toContain("data-restore-entry");
  });
});

describe("U6S-A2: the sample form and the fill-and-focus dispatch", () => {
  it("switches the button copy when the seam resolved a sample link", () => {
    const html = renderGuidance(SAMPLE_URL);
    expect(html).toContain(zhCN.library.empty.try_sample);
    expect(html).not.toContain(zhCN.library.empty.paste_first);
    expect(html).toContain("data-empty-paste-entry");
    // The J6 restore entry stays exactly as it was.
    expect(html).toContain(zhCN.library.browse.empty.restore);
    expect(html).toContain("data-restore-entry");
  });

  it("dispatches fill-and-focus with the sample link (the pure click seam)", () => {
    const focus = vi.fn();
    const fill = vi.fn();
    emptyPasteClick(SAMPLE_URL, focus, fill);
    expect(fill).toHaveBeenCalledTimes(1);
    expect(fill).toHaveBeenCalledWith(SAMPLE_URL);
    expect(focus).not.toHaveBeenCalled();
  });

  it("the default form dispatches focus alone (no fill)", () => {
    const focus = vi.fn();
    const fill = vi.fn();
    emptyPasteClick(null, focus, fill);
    expect(focus).toHaveBeenCalledTimes(1);
    expect(fill).not.toHaveBeenCalled();
  });
});
