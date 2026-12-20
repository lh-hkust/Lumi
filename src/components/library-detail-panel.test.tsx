import { createElement, type ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";

// The detail panel's component scenarios (T U.17b / FR-LB-12), rendered
// with the repo's SSR smoke pattern (renderToString — no jsdom in this
// environment) against the real zh-CN resources. Every panel is built
// through the real state machine (events in → state out), so the
// assertions read as "given these events, the panel shows this". The DOM
// assertions are string-level (the panel's own data-* hooks and the
// rendered copy); every CJK expectation references the locale resource,
// so the i18n gate stays clean.
//
// Radix's Dialog renders through a DOM portal that produces nothing
// under SSR, so the UI dialog layer is mocked into in-place wrappers —
// the organize-ui suite's precedent.

vi.mock("@/components/ui/dialog", () => {
  const passthrough = (slot: string) => {
    const wrapper = ({ children }: { children?: ReactNode }) =>
      createElement("div", { "data-mock-slot": slot }, children);
    return wrapper;
  };
  return {
    Dialog: ({ children, open }: { children?: ReactNode; open?: boolean }) =>
      open ? createElement("div", { "data-mock-slot": "dialog" }, children) : null,
    DialogTrigger: passthrough("trigger"),
    DialogClose: passthrough("close"),
    DialogPortal: passthrough("portal"),
    DialogOverlay: passthrough("overlay"),
    DialogContent: ({
      children,
      closeLabel,
      ...rest
    }: {
      children?: ReactNode;
      closeLabel?: string;
      [key: string]: unknown;
    }) => {
      void closeLabel;
      return createElement("div", { "data-mock-slot": "content", ...rest }, children);
    },
    DialogHeader: passthrough("header"),
    DialogFooter: passthrough("footer"),
    DialogTitle: passthrough("title"),
    DialogDescription: passthrough("description"),
  };
});

import { LibraryCard, LibraryRow } from "@/components/library-browser";
import { LibraryDetailPanel } from "@/components/library-detail-panel";
import { normalizeEntry, type LibraryEntryDto, type StoredFilePresence } from "@/lib/library";
import {
  detailReducer,
  initialDetailState,
  type DetailEvent,
  type DetailState,
} from "@/lib/library-detail-state";

const KEY = { platform: "douyin", work_id: "w1" };

/** A video entry with a cover. */
const VIDEO_ENTRY: LibraryEntryDto = normalizeEntry({
  platform: "douyin",
  work_id: "w1",
  author_name: "author-one",
  title: "Trip diary",
  media_type: "video",
  mode: "post",
  recorded_at: "2026-12-01T00:00:00Z",
  tags: ["trips"],
  groups: [7],
  files: [
    { path: "douyin/a/post/w1/w1.mp4", size: 4096 },
    { path: "douyin/a/post/w1/w1_cover.jpg", size: 512 },
  ],
});

/** A five-picture gallery. */
const GALLERY_ENTRY: LibraryEntryDto = normalizeEntry({
  platform: "douyin",
  work_id: "w2",
  author_name: "author-two",
  media_type: "image_gallery",
  recorded_at: "2026-12-02T00:00:00Z",
  files: [1, 2, 3, 4, 5].map((page) => ({ path: `douyin/a/post/w2/w2_${page}.jpg`, size: 2048 })),
});

const GROUPS = [{ id: 7, name: "travel", entry_count: 1 }];

/** The video's presence: every file on disk unless its path is in `gone`. */
function videoPresence(...gone: string[]): StoredFilePresence[] {
  return VIDEO_ENTRY.files.map((file) => ({
    path: file.path,
    listed_size: file.size,
    on_disk_size: gone.includes(file.path) ? null : file.size,
  }));
}

/** The gallery's presence, every page on disk unless in `gone`. */
function galleryPresence(...gone: string[]): StoredFilePresence[] {
  return GALLERY_ENTRY.files.map((file) => ({
    path: file.path,
    listed_size: file.size,
    on_disk_size: gone.includes(file.path) ? null : file.size,
  }));
}

/** Applies a chain of events from the initial state. */
function stateOf(...events: DetailEvent[]): DetailState {
  return events.reduce(detailReducer, initialDetailState());
}

/** Opens an entry and lands a detail answer for it. */
function openedThen(entry: LibraryEntryDto, files: StoredFilePresence[], seq = 1): DetailEvent[] {
  return [
    { type: "opened", key: { platform: entry.platform, work_id: entry.work_id }, entry, at: 0 },
    { type: "resolved", detail: { entry, files }, seq, at: 42 },
  ];
}

/** Renders the panel for a state. */
function render(state: DetailState): string {
  return renderToString(
    createElement(LibraryDetailPanel, {
      state,
      groups: GROUPS,
      libraryRoot: "D:/Library/collections",
      dispatch: () => undefined,
      onClose: () => undefined,
      onVerify: () => undefined,
      onOpenFolder: () => Promise.resolve(),
    }),
  );
}

/** The opening tag of the element carrying `attr` — attribute order in
 * the rendered tag does not matter to the assertions. */
function tagWith(html: string, attr: string): string {
  const at = html.indexOf(attr);
  expect(at, `${attr} is rendered`).toBeGreaterThan(-1);
  return html.slice(html.lastIndexOf("<", at), html.indexOf(">", at) + 1);
}

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

// ---------------------------------------------------------------------------
// FR-LB-12-A1 — the video entry
// ---------------------------------------------------------------------------

describe("FR-LB-12-A1: a video entry opens on a video element fed from the library", () => {
  it("renders the card's entry at once, with the video source, while the files are read", () => {
    const html = render(stateOf({ type: "opened", key: KEY, entry: VIDEO_ENTRY, at: 0 }));
    expect(html).toContain('data-detail-panel="video"');
    expect(html).toContain('data-detail-status="checking"');
    expect(html).toContain("library-media");
    expect(html).toContain("douyin%2Fa%2Fpost%2Fw1%2Fw1.mp4");
    expect(html).toContain("<video");
    expect(html).toContain("controls");
    // The file list shows the recorded files and says it is still checking.
    expect(html).toContain(zhCN.library.detail.checking);
    expect(html).toContain('data-file-state="checking"');
  });

  it("shows the metadata summary, the location and each file once the read lands", () => {
    const html = render(stateOf(...openedThen(VIDEO_ENTRY, videoPresence())));
    expect(html).toContain('data-detail-status="ready"');
    expect(html).toContain('data-detail-ready-ms="42"');
    // J8 step 2b: metadata, tags, groups, file location.
    expect(html).toContain("author-one");
    expect(html).toContain("Trip diary");
    expect(html).toContain('data-detail-tags="trips"');
    expect(html).toContain('data-detail-groups="travel"');
    expect(html).toContain("D:/Library/collections/douyin/a/post/w1");
    expect(html).toContain(zhCN.library.detail.open_folder);
    expect(html).toContain('data-detail-open-folder="true"');
    // The file list, in manifest order, each present.
    expect(html).toContain('data-detail-file="douyin/a/post/w1/w1.mp4" data-file-state="present"');
    expect(html).toContain(
      'data-detail-file="douyin/a/post/w1/w1_cover.jpg" data-file-state="present"',
    );
    // An intact entry offers no reconcile entry.
    expect(html).not.toContain("data-detail-verify");
  });

  it("an unplayable video is a readable error, not a broken element", () => {
    const html = render(
      stateOf(...openedThen(VIDEO_ENTRY, videoPresence()), { type: "video-failed" }),
    );
    expect(html).toContain('data-detail-video-error="true"');
    expect(html).toContain(zhCN.library.detail.video_failed);
    expect(html).not.toContain("<video");
    // The rest of the panel — the location — stays.
    expect(html).toContain('data-detail-open-folder="true"');
  });
});

// ---------------------------------------------------------------------------
// FR-LB-12-A2 — the gallery
// ---------------------------------------------------------------------------

describe("FR-LB-12-A2: a five-picture gallery pages through its file list", () => {
  it("opens on the first of five pages", () => {
    const html = render(stateOf(...openedThen(GALLERY_ENTRY, galleryPresence())));
    expect(html).toContain('data-detail-panel="gallery"');
    expect(html).toContain('data-detail-page="1/5"');
    expect(html).toContain("1 / 5");
    expect(tagWith(html, "data-detail-page-prev")).toMatch(/\sdisabled=""/);
    expect(tagWith(html, "data-detail-page-next")).not.toMatch(/\sdisabled=""/);
  });

  it("reaches the last page and stops there", () => {
    const html = render(
      stateOf(...openedThen(GALLERY_ENTRY, galleryPresence()), { type: "page-set", page: 4 }),
    );
    expect(html).toContain('data-detail-page="5/5"');
    expect(tagWith(html, "data-detail-page-next")).toMatch(/\sdisabled=""/);
    expect(tagWith(html, "data-detail-page-prev")).not.toMatch(/\sdisabled=""/);
  });

  it("a page whose file is gone says so on that page", () => {
    const html = render(
      stateOf(...openedThen(GALLERY_ENTRY, galleryPresence("douyin/a/post/w2/w2_3.jpg")), {
        type: "page-set",
        page: 2,
      }),
    );
    expect(html).toContain('data-detail-page="3/5"');
    // Two pages are still previewable, so the gallery stays up with the
    // partial notice and the reconcile entry.
    expect(html).toContain('data-detail-partial-count="1"');
    expect(html).toContain('data-detail-verify="true"');
  });
});

// ---------------------------------------------------------------------------
// FR-LB-12-A3 — the missing state
// ---------------------------------------------------------------------------

describe("FR-LB-12-A3: an entry whose files are gone shows the missing state", () => {
  it("replaces the preview with the missing notice and the reconcile entry", () => {
    const html = render(
      stateOf(...openedThen(VIDEO_ENTRY, videoPresence("douyin/a/post/w1/w1.mp4"))),
    );
    expect(html).toContain('data-detail-panel="missing"');
    expect(html).toContain('data-detail-missing="true"');
    expect(html).toContain('data-detail-missing-count="1"');
    expect(html).toContain(zhCN.library.detail.missing_title);
    expect(html).toContain(zhCN.library.detail.missing_body);
    expect(html).toContain('data-detail-verify="true"');
    expect(html).toContain(zhCN.library.verify.button);
    expect(html).toContain('data-detail-recheck="true"');
    // No broken media element, and the rest of the panel is intact.
    expect(html).not.toContain("<video");
    expect(html).toContain(zhCN.library.detail.file_missing);
    expect(html).toContain('data-detail-file="douyin/a/post/w1/w1.mp4" data-file-state="missing"');
    expect(html).toContain('data-detail-open-folder="true"');
  });

  it("every page gone is the missing state for a gallery too", () => {
    const html = render(
      stateOf(
        ...openedThen(GALLERY_ENTRY, galleryPresence(...GALLERY_ENTRY.files.map((f) => f.path))),
      ),
    );
    expect(html).toContain('data-detail-panel="missing"');
    expect(html).not.toContain("data-detail-gallery");
  });
});

// ---------------------------------------------------------------------------
// The hostile branches — the entry left the library, the read failed
// ---------------------------------------------------------------------------

describe("the hostile branches never leave a blank panel", () => {
  it("an entry that left the library is named, with a way to read again", () => {
    const html = render(
      stateOf(
        { type: "opened", key: KEY, entry: VIDEO_ENTRY, at: 0 },
        { type: "not-found", seq: 1 },
      ),
    );
    expect(html).toContain('data-detail-panel="not-found"');
    expect(html).toContain(zhCN.library.detail.not_found_title);
    expect(html).toContain(zhCN.library.detail.not_found_body);
    expect(html).toContain("Trip diary");
    expect(html).toContain('data-detail-recheck="true"');
    expect(html).not.toContain("<video");
    expect(html).not.toContain("data-detail-verify");
  });

  it("a failed read is an error with the code and a retry", () => {
    const html = render(
      stateOf(
        { type: "opened", key: KEY, entry: VIDEO_ENTRY, at: 0 },
        { type: "failed", seq: 1, code: "disk_error" },
      ),
    );
    expect(html).toContain('data-detail-panel="failed"');
    expect(html).toContain(zhCN.library.detail.failed);
    expect(html).toContain('data-detail-error-code="disk_error"');
    expect(html).toContain('data-detail-recheck="true"');
    expect(html).not.toContain("<video");
  });

  it("an entry without previewable media says so", () => {
    const bare: LibraryEntryDto = normalizeEntry({
      platform: "douyin",
      work_id: "w9",
      author_name: "author",
      media_type: "video",
      recorded_at: "2026-12-03T00:00:00Z",
      files: [{ path: "douyin/a/post/w9/w9_data.json", size: 12 }],
    });
    const html = render(
      stateOf(
        ...openedThen(bare, [
          { path: "douyin/a/post/w9/w9_data.json", listed_size: 12, on_disk_size: 12 },
        ]),
      ),
    );
    expect(html).toContain('data-detail-panel="none"');
    expect(html).toContain(zhCN.library.detail.no_preview);
  });
});

// ---------------------------------------------------------------------------
// The open entry on the cards
// ---------------------------------------------------------------------------

describe("a card carries the open entry outside the organize mode", () => {
  const organize = {
    selecting: false,
    selected: false,
    onToggle: () => undefined,
    onTag: () => undefined,
    onGroup: () => undefined,
  };

  it("renders the whole card as the open button, above nothing the icons need", () => {
    const html = renderToString(
      createElement(LibraryCard, { entry: VIDEO_ENTRY, ...organize, onOpen: () => undefined }),
    );
    expect(html).toContain('data-detail-open="w1"');
    expect(html).toContain(zhCN.library.detail.open_entry.replace("{{title}}", "Trip diary"));
    // M6 T6.5 (PB-4): the organize icons mount on hover/focus only — the
    // resting SSR card carries no action DOM (the mount decision is
    // table-tested in browse-layout.test.ts; the live hover pass is the
    // browser evidence, DR-1).
    expect(html).not.toContain('data-card-tag="w1"');
    expect(html).not.toContain('data-card-group="w1"');
  });

  it("has no open entry in the organize mode, where the card selects", () => {
    const html = renderToString(
      createElement(LibraryCard, {
        entry: VIDEO_ENTRY,
        ...organize,
        selecting: true,
        onOpen: () => undefined,
      }),
    );
    expect(html).not.toContain("data-detail-open");
    expect(html).toContain('data-organize-toggle="w1"');
  });

  it("a list row opens the panel the same way", () => {
    const html = renderToString(
      createElement(LibraryRow, { entry: VIDEO_ENTRY, ...organize, onOpen: () => undefined }),
    );
    expect(html).toContain('data-detail-open="w1"');
  });
});
