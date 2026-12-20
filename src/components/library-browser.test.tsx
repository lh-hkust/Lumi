import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";
import {
  CardOrganizeActions,
  EmptyLibraryGuidance,
  LibraryCard,
  LibraryRow,
  NoResultsGuidance,
  TimelineHeader,
} from "@/components/library-browser";
import { resetCoverTones, rememberTone } from "@/components/app/cover-tone";
import { groupEntriesByCollectedDate } from "@/components/app/timeline-groups";
import { emptyPasteClick } from "@/lib/library-browse-state";
import { normalizeEntry, rememberCover, type LibraryEntryDto } from "@/lib/library";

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

// ---------------------------------------------------------------------------
// M6 T6.5 (A3/A5): the hostile faces and the new empty/no-results/timeline
// copy — SSR renders against the shipped zh-CN resources (DR-1).
// ---------------------------------------------------------------------------

const ORGANIZE = {
  selecting: false,
  selected: false,
  onToggle: () => undefined,
  onTag: () => undefined,
  onGroup: () => undefined,
};

/** A minimal entry; files/tags default empty (the hostile baseline). */
function cardEntry(overrides: Partial<LibraryEntryDto> = {}): LibraryEntryDto {
  return {
    ...normalizeEntry({ platform: "douyin", work_id: "hx1" }),
    ...overrides,
  };
}

describe("hostile: the coverless card is a typed placeholder, never a gray block", () => {
  it("no cover file → the media-type icon face with its missing copy", () => {
    const html = renderToString(
      createElement(LibraryCard, { entry: cardEntry({ media_type: "image_gallery" }), ...ORGANIZE }),
    );
    expect(html).toContain('data-cover-state="missing"');
    expect(html).toContain(zhCN.library.cover.missing);
    // The theme-tinted ground is token-derived color-mix, not a gray block.
    expect(html).toContain("color-mix(in oklab, var(--primary) 10%, var(--secondary))");
    expect(html).not.toContain('class="bg-secondary aspect-square');
  });

  it("a missing-field DTO still renders a card (no white screen)", () => {
    const sparse = normalizeEntry({ platform: "douyin", work_id: "hx2", title: null });
    const html = renderToString(createElement(LibraryCard, { entry: sparse, ...ORGANIZE }));
    expect(html).toContain('data-entry-work-id="hx2"');
    expect(html).toContain('data-cover-state="missing"');
    // The title fallback is the work id, never an empty crash.
    expect(html).toContain("hx2");
  });

  it("a cover path without a cached byte yet is the loading ground", () => {
    const html = renderToString(
      createElement(LibraryCard, {
        entry: cardEntry({
          work_id: "hx3",
          files: [{ path: "douyin/a/hx3_cover.jpg", size: 10 }],
        }),
        ...ORGANIZE,
      }),
    );
    expect(html).toContain('data-cover-state="loading"');
  });

  it("a cached cover renders the image; a sampled tone becomes its ground", () => {
    resetCoverTones();
    const path = "douyin/a/hx4_cover.jpg";
    rememberCover(path, "data:image/jpeg;base64,QUJD");
    rememberTone(path, "rgb(10 20 30)");
    const html = renderToString(
      createElement(LibraryCard, {
        entry: cardEntry({ work_id: "hx4", files: [{ path, size: 10 }] }),
        ...ORGANIZE,
      }),
    );
    expect(html).toContain('data-cover-state="ready"');
    expect(html).toContain("data:image/jpeg;base64,QUJD");
    expect(html).toContain("background-color:rgb(10 20 30)");
  });

  it("the list row carries the same hostile placeholder", () => {
    const html = renderToString(
      createElement(LibraryRow, { entry: cardEntry({ work_id: "hx5" }), ...ORGANIZE }),
    );
    expect(html).toContain('data-cover-state="missing"');
  });
});

describe("M6 T6.5 A3: the three-way empty split's copy", () => {
  it("the empty library speaks the memory-keeper voice with the brand glow", () => {
    const html = renderGuidance(null);
    expect(html).toContain(zhCN.library.empty.quiet_title);
    expect(html).toContain(zhCN.library.empty.quiet_desc);
    expect(html).toContain(zhCN.library.empty.platforms_hint);
    expect(html).toContain("data-empty-library");
    expect(html).toContain("var(--brand-from)");
  });

  it("search-no-match and filter-no-match are distinct faces with one way out", () => {
    const search = renderToString(
      createElement(NoResultsGuidance, { searchActive: true, onClear: () => undefined }),
    );
    expect(search).toContain('data-no-results="search"');
    expect(search).toContain(zhCN.library.browse.no_search.title);
    expect(search).toContain(zhCN.library.browse.no_search.desc);
    expect(search).toContain("data-no-results-clear");

    const filter = renderToString(
      createElement(NoResultsGuidance, { searchActive: false, onClear: () => undefined }),
    );
    expect(filter).toContain('data-no-results="filter"');
    expect(filter).toContain(zhCN.library.browse.no_filter.title);
    expect(filter).not.toContain(zhCN.library.browse.no_search.title);
  });
});

describe("M6 T6.5 A2: the timeline group header", () => {
  it("renders the today bucket's localized label and count", () => {
    const entry = cardEntry({ work_id: "tl1", recorded_at: new Date().toISOString() });
    const groups = groupEntriesByCollectedDate([entry], Date.now());
    const html = renderToString(createElement(TimelineHeader, { group: groups[0] }));
    expect(html).toContain('data-timeline-header="today"');
    expect(html).toContain(zhCN.library.timeline.count.replace("{{count}}", "1"));
    // The today word itself (the date face is locale-formatted).
    expect(html).toContain(zhCN.library.timeline.today.split(" · ")[0]);
  });
});

describe("M6 T6.5 fix round P3-1: the mounted action layer's positive face", () => {
  it("renders both direct entries with their labels and hooks when mounted", () => {
    // The resting card carries no action DOM (PB-4, the negative pair
    // above); this is the mounted layer itself — the face the hover /
    // keyboard-focus decision (cardActionsVisible, table-tested in
    // browse-layout.test.ts) mounts.
    const html = renderToString(
      createElement(CardOrganizeActions, {
        entry: cardEntry({ work_id: "px1" }),
        onTag: () => undefined,
        onGroup: () => undefined,
      }),
    );
    expect(buttonTagOf(html, 'data-card-tag="px1"')).toContain(zhCN.library.organize.card_tag);
    expect(buttonTagOf(html, 'data-card-group="px1"')).toContain(zhCN.library.organize.card_group);
  });
});

/** The button markup carrying a data hook (the organize suites' helper shape). */
function buttonTagOf(html: string, hook: string): string {
  const at = html.indexOf(hook);
  expect(at).toBeGreaterThanOrEqual(0);
  const start = html.lastIndexOf("<button", at);
  const end = html.indexOf("</button>", at);
  return html.slice(start, end);
}
