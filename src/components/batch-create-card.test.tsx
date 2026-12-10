import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";

import zhCN from "@/locales/zh-CN.json";

import { freshInstallOptions, type ListingProbe } from "@/lib/acquisition";
import { BatchCreateCard } from "@/components/batch-create-card";

// The U13-A3 component scenarios (T U.13, UX-R1-15a): the J2 author
// card's mode tabs under the repo's SSR smoke pattern (renderToString —
// no jsdom in this environment), against the real zh-CN resources. The
// keyboard transitions themselves are table-tested in
// `src/lib/tablist-nav.test.ts` (the pure core); these pin the
// *rendered* contract — the tablist/tab aria shape, the roving
// tabindex, and the refused tab's exclusion shape (J2-E2 stays as it
// was: greyed with its reason, never in the roving order).
//
// UX-R1-15b (the author card's work-count context line — "N works") is
// registered NOT DONE with the source-level reason: the J2 probe
// response chain carries no work-count field. `AuthorProfile` /
// `AuthorMeta` (src-tauri/src/platform/contract.rs) hold only the
// id/nickname/avatar/bio quad; the douyin listing translation
// (src-tauri/src/platform/douyin/list.rs) reads `aweme_list` /
// `has_more` / `max_cursor` only (no aweme_count); `PageBatch` is
// items-only; and the UI `ListingProbe`/`AuthorProfile` mirror that
// shape (src/lib/acquisition.ts). No field to render, and inventing an
// extra request or an API field is out of bounds (the task's own
// rule).

/** A three-mode probe: posts public, likes hidden (J2-E2), collections public. */
function authorProbe(): ListingProbe {
  return {
    platform: "douyin",
    reference_id: "MS4wLjABAAAAexample",
    author: {
      author_id: "MS4wLjABAAAAexample",
      nickname: "Sample author",
      avatar_url: "https://cdn.mock.example/avatar.jpg",
      bio: "Sample author bio",
    },
    modes: [
      { kind: "author_posts", refusal: null },
      { kind: "author_likes", refusal: "target_not_public" },
      { kind: "author_collections", refusal: null },
    ],
  };
}

/** The card's no-op callbacks (the wiring is H1's live pass). */
const NOOPS = {
  onSelectMode: () => undefined,
  onToggleDrawer: () => undefined,
  onOptionsChange: () => undefined,
  onToggleSchedule: () => undefined,
  onScheduleModeSelect: () => undefined,
  onSchedulePresetSelect: () => undefined,
  onScheduleCustomInput: () => undefined,
  onCreate: () => undefined,
};

beforeAll(async () => {
  // Importing @/i18n initializes the shared i18next singleton; the
  // copy assertions run against the shipped zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders the card with the given selected mode (the bar is fixture-built). */
function renderCard(selectedMode: string | null): string {
  return renderToString(
    createElement(BatchCreateCard, {
      bar: {
        kind: "author-card",
        url: "https://www.douyin.com/user/MS4wLjABAAAAexample",
        probe: authorProbe(),
        selectedMode,
        drawerOpen: false,
        creating: false,
        createError: null,
        schedule: null,
      },
      options: freshInstallOptions(),
      namingPreview: null,
      namingError: null,
      ...NOOPS,
    }),
  );
}

/** One tab's whole opening tag (attribute order agnostic — the tag is
 * matched whole, then its own attributes asserted within it). */
function tabTag(html: string, kind: string): string {
  const match = html.match(new RegExp(`<button[^>]*data-batch-tab="${kind}"[^>]*>`));
  if (match === null) throw new Error(`the ${kind} tab did not render`);
  return match[0];
}

describe("U13-A3: the mode tabs' tablist/tab semantics", () => {
  it("the tablist renders with its accessible name and every tab carries role=tab", () => {
    const html = renderCard("author_posts");
    expect(html).toContain('role="tablist"');
    // The accessible name rides the tablist (the attribute plus the
    // shipped resource, asserted apart — see the combobox suite's note).
    expect(html).toContain("aria-label=");
    expect(html).toContain(zhCN.library.batch.modes);
    // All three tabs render as tabs with their data hooks.
    for (const kind of ["author_posts", "author_likes", "author_collections"]) {
      expect(tabTag(html, kind)).toContain('role="tab"');
    }
    expect((html.match(/role="tab"/g) ?? []).length).toBe(3);
  });

  it("the selected tab alone carries aria-selected=true", () => {
    const html = renderCard("author_posts");
    expect(tabTag(html, "author_posts")).toContain('aria-selected="true"');
    expect(tabTag(html, "author_likes")).toContain('aria-selected="false"');
    expect(tabTag(html, "author_collections")).toContain('aria-selected="false"');
  });

  it("the roving tabindex: the selected tab is the single tab stop (tabindex=0), the others -1", () => {
    const html = renderCard("author_posts");
    expect(tabTag(html, "author_posts")).toContain('tabindex="0"');
    expect(tabTag(html, "author_likes")).toContain('tabindex="-1"');
    expect(tabTag(html, "author_collections")).toContain('tabindex="-1"');
  });

  it("an unselected tablist keeps every tab out of the tab order (arrows land first)", () => {
    // selectedMode null (the arrow wiring's -1 case): no tab stop exists
    // inside the list; the tablist's keydown lands the first arrow on
    // the first enabled tab (tablist-nav's -1 branch).
    const html = renderCard(null);
    for (const kind of ["author_posts", "author_collections"]) {
      expect(tabTag(html, kind)).toContain('tabindex="-1"');
    }
  });

  it("the refused tab stays disabled and out of the roving order (J2-E2 unchanged)", () => {
    const html = renderCard("author_posts");
    expect(tabTag(html, "author_likes")).toContain('disabled=""');
    // Its reason row renders beneath (the existing E2 behavior).
    expect(html).toContain(zhCN.errors.target_not_public);
  });

  it("the tab labels render through the browse filters' own keys (one spelling)", () => {
    const html = renderCard("author_posts");
    expect(html).toContain(`>${zhCN.library.browse.mode_post}<`);
    expect(html).toContain(`>${zhCN.library.browse.mode_like}<`);
    expect(html).toContain(`>${zhCN.library.browse.mode_collect}<`);
  });
});
