// @vitest-environment jsdom
import { createElement } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";

import { LibraryCard } from "@/components/library-browser";
import type { LibraryEntryDto } from "@/lib/library";

// The card action layer's REAL-DOM mount lane (M7 T7.1, PB-4 / DR-1 closure),
// complementary to the SSR resting-card contract in library-organize-ui.test.tsx
// and the pure mount decision in browse-layout.test.ts (cardActionsVisible):
// a jsdom mount where hover and keyboard focus actually mount the organize
// actions, leave/blur unmount them, focus moving within the card keeps them,
// and the multi-select mode never mounts them. renderToString renders only
// the resting card, so the live mount/unmount transitions are owned here.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

afterEach(() => {
  cleanup();
});

function entry(overrides: Partial<LibraryEntryDto> = {}): LibraryEntryDto {
  return {
    platform: "douyin",
    work_id: "w1",
    author_name: "Author",
    author_id: "a-1",
    title: "A work",
    description: null,
    published_at: null,
    media_type: "video",
    mode: "post",
    recorded_at: "2026-12-10T00:00:00Z",
    files: [],
    tags: [],
    groups: [],
    ...overrides,
  };
}

const NOOP = () => undefined;

/** Mount one card beside an outside node (a blur/mouse-out relatedTarget). */
function renderCard(props: {
  selecting?: boolean;
  selected?: boolean;
  onTag?: (key: { platform: string; work_id: string }) => void;
  onGroup?: (key: { platform: string; work_id: string }) => void;
  onOpen?: (entry: LibraryEntryDto) => void;
  tags?: string[];
}) {
  const onTag = props.onTag ?? NOOP;
  const onGroup = props.onGroup ?? NOOP;
  const utils = render(
    createElement(
      "div",
      null,
      createElement("div", { "data-outside": "true" }),
      createElement(LibraryCard, {
        entry: entry({ tags: props.tags ?? [] }),
        selecting: props.selecting ?? false,
        selected: props.selected ?? false,
        onToggle: NOOP,
        onTag,
        onGroup,
        onOpen: props.onOpen ?? NOOP,
      }),
    ),
  );
  const card = utils.container.querySelector('[data-entry-work-id="w1"]') as HTMLElement;
  const outside = utils.container.querySelector('[data-outside="true"]') as HTMLElement;
  return { ...utils, card, outside, onTag, onGroup };
}

const TAG_ACTION = '[data-card-tag="w1"]';
const GROUP_ACTION = '[data-card-group="w1"]';
const OPEN_BUTTON = '[data-detail-open="w1"]';

describe("PB-4: the action layer mounts on hover and unmounts on leave", () => {
  it("at rest the layer is unmounted while the tag badges stay", () => {
    const { container } = renderCard({ tags: ["trips", "guides"] });
    expect(container.querySelector(TAG_ACTION)).toBeNull();
    expect(container.querySelector(GROUP_ACTION)).toBeNull();
    expect(container.querySelector('[data-entry-tags="trips,guides"]')).not.toBeNull();
  });

  it("hover mounts both actions; leaving the card unmounts them", () => {
    const { container, card, outside } = renderCard({});
    fireEvent.mouseOver(card);
    expect(container.querySelector(TAG_ACTION)).not.toBeNull();
    expect(container.querySelector(GROUP_ACTION)).not.toBeNull();
    fireEvent.mouseOut(card, { relatedTarget: outside });
    expect(container.querySelector(TAG_ACTION)).toBeNull();
    expect(container.querySelector(GROUP_ACTION)).toBeNull();
  });
});

describe("PB-4: keyboard focus mounts the layer (the a11y lane)", () => {
  it("focusing the card's open button mounts the actions", () => {
    const { container, card } = renderCard({});
    const open = card.querySelector(OPEN_BUTTON) as HTMLButtonElement;
    fireEvent.focus(open);
    expect(container.querySelector(TAG_ACTION)).not.toBeNull();
    expect(container.querySelector(GROUP_ACTION)).not.toBeNull();
  });

  it("blur out of the card unmounts the actions", () => {
    const { container, card, outside } = renderCard({});
    const open = card.querySelector(OPEN_BUTTON) as HTMLButtonElement;
    fireEvent.focus(open);
    expect(container.querySelector(TAG_ACTION)).not.toBeNull();
    fireEvent.blur(open, { relatedTarget: outside });
    expect(container.querySelector(TAG_ACTION)).toBeNull();
  });

  it("focus moving within the card keeps the layer mounted", () => {
    const { container, card } = renderCard({});
    const open = card.querySelector(OPEN_BUTTON) as HTMLButtonElement;
    fireEvent.focus(open);
    const tag = container.querySelector(TAG_ACTION) as HTMLButtonElement;
    // Blur toward a node still inside the card: currentTarget.contains holds.
    fireEvent.blur(open, { relatedTarget: tag });
    expect(container.querySelector(TAG_ACTION)).not.toBeNull();
  });
});

describe("PB-4: the multi-select mode never mounts the layer", () => {
  it("in select mode the card is its own toggle; hover does not mount the actions", () => {
    const { container, card } = renderCard({ selecting: true });
    fireEvent.mouseOver(card);
    expect(container.querySelector(TAG_ACTION)).toBeNull();
    expect(container.querySelector('[data-organize-toggle="w1"]')).not.toBeNull();
  });
});

describe("the mounted actions route the entry key", () => {
  it("clicking tag / group fires the callbacks with the entry key", () => {
    const onTag = vi.fn();
    const onGroup = vi.fn();
    const { container, card } = renderCard({ onTag, onGroup });
    fireEvent.mouseOver(card);
    fireEvent.click(container.querySelector(TAG_ACTION)!);
    fireEvent.click(container.querySelector(GROUP_ACTION)!);
    expect(onTag).toHaveBeenCalledWith({ platform: "douyin", work_id: "w1" });
    expect(onGroup).toHaveBeenCalledWith({ platform: "douyin", work_id: "w1" });
  });
});
