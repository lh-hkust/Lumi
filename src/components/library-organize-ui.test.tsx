import { createElement, type ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";

// The organize surfaces' component scenarios (T U.17a): the tag filter
// row, the groups sidebar, the multi-select bar, the card's organize
// faces, and the dialogs — rendered with the repo's SSR smoke pattern
// (renderToString — no jsdom in this environment) against the real
// zh-CN resources. The DOM assertions are string-level (the surfaces'
// own data-* hooks and the rendered copy), the accounts-page precedent's
// mode; every CJK expectation references the locale resource, so the
// i18n gate stays clean.
//
// Radix's Dialog renders through a DOM portal that produces nothing
// under SSR, so the UI dialog layer is mocked into in-place wrappers —
// the following-select-dialog suite's precedent.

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
      // The close label is the adapter's concern; the mock drops it.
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
import { LibraryGroupSidebar } from "@/components/library-group-sidebar";
import { LibraryOrganizeBar } from "@/components/library-organize-bar";
import {
  OrganizeGroupDialog,
  OrganizeManageTagsDialog,
  OrganizeTagDialog,
} from "@/components/library-organize-dialogs";
import { OrganizeDeleteDialog, OrganizeNameDialog } from "@/components/library-organize-prompts";
import { LibraryTagFilter } from "@/components/library-tag-filter";
import type { LibraryEntryDto } from "@/lib/library";
import type { LibraryGroupDto, LibraryTagDto } from "@/lib/library-organize";
import {
  initialOrganizeState,
  type LibraryOrganizeState,
  type MembershipState,
} from "@/lib/library-organize-state";

const COPY = zhCN.library.organize;
/** The "carried by nobody" membership (typed: createElement's overloads
 * widen a bare string literal in an inline callback). */
const NONE: MembershipState = "none";
const NOOP = () => undefined;

const TAGS: LibraryTagDto[] = [
  { id: 1, name: "trips", entry_count: 3 },
  { id: 2, name: "guides", entry_count: 1 },
];
const GROUPS: LibraryGroupDto[] = [
  { id: 7, name: "travel", entry_count: 2 },
  { id: 8, name: "empty group", entry_count: 0 },
];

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

/** The single opening `<button …>` tag that carries the hook. */
function buttonTag(html: string, hook: string): string {
  const tag = (html.match(/<button[^>]*>/g) ?? []).find((candidate) => candidate.includes(hook));
  if (tag === undefined) throw new Error(`no button carries ${hook}`);
  return tag;
}

/** Whether a button tag carries the disabled attribute (the Tailwind
 * `disabled:` variants in its class list are not the attribute). */
function isDisabled(tag: string): boolean {
  return tag.includes('disabled=""');
}

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

describe("the tag filter row (FR-LB-10)", () => {
  function renderFilter(
    tags: LibraryTagDto[],
    selected: string[],
    tagMatch: "any" | "all" = "any",
  ) {
    return renderToString(
      createElement(LibraryTagFilter, {
        tags,
        selected,
        tagMatch,
        onToggleTag: NOOP,
        onTagMatch: NOOP,
        onManage: NOOP,
      }),
    );
  }

  it("empty state: no tags — the guidance line instead of an empty control", () => {
    const html = renderFilter([], []);
    expect(html).toContain(COPY.tags_empty);
    expect(html).toContain('data-tag-filter-empty="true"');
    expect(html).not.toContain('data-tags-manage="true"');
  });

  it("normal state: one chip per tag with its count; the active chip reads pressed", () => {
    const html = renderFilter(TAGS, ["trips"]);
    expect(html).toContain(COPY.tags_title);
    const active = buttonTag(html, 'data-tag-chip="trips"');
    const idle = buttonTag(html, 'data-tag-chip="guides"');
    expect(active).toContain('aria-pressed="true"');
    expect(active).toContain('data-tag-active="true"');
    expect(idle).toContain('aria-pressed="false"');
    expect(html).toContain('data-tags-manage="true"');
    // One active tag: the match switch has nothing to switch.
    expect(html).not.toContain('data-tag-match="true"');
  });

  it("two active tags reveal the union / intersection switch", () => {
    const html = renderFilter(TAGS, ["guides", "trips"], "all");
    expect(html).toContain('data-tag-match="true"');
    expect(buttonTag(html, 'data-tag-match-all="true"')).toContain('aria-pressed="true"');
    expect(buttonTag(html, 'data-tag-match-any="true"')).toContain('aria-pressed="false"');
  });
});

describe("the groups sidebar (FR-LB-11)", () => {
  function renderSidebar(activeGroupId: number | null, groups = GROUPS) {
    return renderToString(
      createElement(LibraryGroupSidebar, {
        groups,
        activeGroupId,
        onSelect: NOOP,
        onCreate: NOOP,
        onRename: NOOP,
        onDelete: NOOP,
      }),
    );
  }

  it("empty state: no groups yet, with the new-group entry right there", () => {
    const html = renderSidebar(null, []);
    expect(html).toContain(COPY.groups_empty);
    expect(html).toContain('data-organize-groups-empty="true"');
    expect(html).toContain('data-organize-create-group="true"');
    expect(buttonTag(html, 'data-organize-group="all"')).toContain('aria-current="true"');
  });

  it("normal state: every group with its live count; the browsed group reads current", () => {
    const html = renderSidebar(7);
    expect(buttonTag(html, 'data-organize-group="7"')).toContain('aria-current="true"');
    // An inactive row carries no aria-current at all (React omits it).
    expect(buttonTag(html, 'data-organize-group="8"')).not.toContain("aria-current");
    expect(buttonTag(html, 'data-organize-group="all"')).not.toContain("aria-current");
    expect(html).toContain(COPY.group_count.replace("{{count}}", "2"));
    // The rename / delete entries name their group.
    expect(html).toContain(COPY.group_rename.replace("{{name}}", "travel"));
    expect(html).toContain(COPY.group_delete.replace("{{name}}", "empty group"));
  });
});

describe("the multi-select bar (J8 step 3)", () => {
  function renderBar(selectedCount: number, matchCount: number) {
    return renderToString(
      createElement(LibraryOrganizeBar, {
        selectedCount,
        matchCount,
        busy: false,
        onSelectAll: NOOP,
        onClear: NOOP,
        onTag: NOOP,
        onGroup: NOOP,
        onRemove: NOOP,
      }),
    );
  }

  it("empty state: nothing selected — the hint, and the organize actions wait", () => {
    const html = renderBar(0, 40);
    expect(html).toContain(COPY.bar_hint);
    expect(isDisabled(buttonTag(html, 'data-organize-tag="true"'))).toBe(true);
    expect(isDisabled(buttonTag(html, 'data-organize-group="true"'))).toBe(true);
    expect(isDisabled(buttonTag(html, 'data-organize-select-all="true"'))).toBe(false);
  });

  it("normal state: the selection count, and both organize actions enabled", () => {
    const html = renderBar(3, 40);
    expect(html).toContain(COPY.selected.replace("{{count}}", "3"));
    expect(isDisabled(buttonTag(html, 'data-organize-tag="true"'))).toBe(false);
    expect(isDisabled(buttonTag(html, 'data-organize-group="true"'))).toBe(false);
    expect(html).toContain(COPY.select_all.replace("{{count}}", "40"));
  });
});

describe("the card's organize faces", () => {
  const props = {
    selecting: false,
    selected: false,
    onToggle: NOOP,
    onTag: NOOP,
    onGroup: NOOP,
  };

  it("outside the mode at rest: the action layer is unmounted (PB-4) and the tag badges stay", () => {
    // M6 T6.5 (PB-4): the hover action layer mounts only on hover/keyboard
    // focus — an SSR render is the resting card, so the two direct entries
    // are NOT in the DOM. The mount decision is table-tested in
    // browse-layout.test.ts (cardActionsVisible); the live hover pass is
    // the ego-browser evidence (DR-1's boundary).
    const html = renderToString(
      createElement(LibraryCard, { entry: entry({ tags: ["trips", "guides"] }), ...props }),
    );
    expect(html).not.toContain('data-card-tag="w1"');
    expect(html).not.toContain('data-card-group="w1"');
    expect(html).toContain('data-entry-tags="trips,guides"');
    expect(html).not.toContain('data-organize-toggle="w1"');
  });

  it("in the mode: the whole card is the selection toggle; the direct entries step aside", () => {
    const idle = renderToString(
      createElement(LibraryCard, { entry: entry(), ...props, selecting: true }),
    );
    expect(buttonTag(idle, 'data-organize-toggle="w1"')).toContain('aria-pressed="false"');
    expect(idle).toContain('data-entry-selected="false"');
    expect(idle).not.toContain('data-card-tag="w1"');

    const chosen = renderToString(
      createElement(LibraryCard, { entry: entry(), ...props, selecting: true, selected: true }),
    );
    expect(buttonTag(chosen, 'data-organize-toggle="w1"')).toContain('aria-pressed="true"');
    expect(chosen).toContain('data-entry-selected="true"');
    expect(chosen).toContain('data-entry-check="true"');
  });

  it("the list row carries the same faces", () => {
    const html = renderToString(
      createElement(LibraryRow, {
        entry: entry({ tags: ["trips"] }),
        ...props,
        selecting: true,
        selected: true,
      }),
    );
    expect(buttonTag(html, 'data-organize-toggle="w1"')).toContain('aria-pressed="true"');
    expect(html).toContain('data-entry-tags="trips"');
  });
});

describe("the membership dialogs (J8 steps 4a/4b)", () => {
  const selected = [{ platform: "douyin", work_id: "w1" }];

  function stateWith(overrides: Partial<LibraryOrganizeState>): LibraryOrganizeState {
    return { ...initialOrganizeState(), selected, dialog: { type: "tag" }, ...overrides };
  }

  it("shows every tag with its three-state toggle (all / mixed / none)", () => {
    const states: Record<string, MembershipState> = { trips: "all", guides: "some" };
    const html = renderToString(
      createElement(OrganizeTagDialog, {
        state: stateWith({}),
        tags: TAGS,
        membershipOf: (name) => states[name] ?? "none",
        onToggle: NOOP,
        onNewDraft: NOOP,
        onSubmitNew: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(COPY.tag_dialog.title);
    expect(html).toContain(COPY.tag_dialog.description.replace("{{count}}", "1"));
    expect(buttonTag(html, 'data-organize-option="trips"')).toContain('aria-pressed="true"');
    expect(buttonTag(html, 'data-organize-option="guides"')).toContain('aria-pressed="mixed"');
    expect(html).toContain(COPY.membership_mixed);
  });

  it("empty state: no tags yet — the create line says how the first one is made", () => {
    const html = renderToString(
      createElement(OrganizeGroupDialog, {
        state: stateWith({ dialog: { type: "group" } }) as LibraryOrganizeState,
        groups: [],
        membershipOf: () => NONE,
        onToggle: NOOP,
        onNewDraft: NOOP,
        onSubmitNew: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(COPY.group_dialog.empty);
    expect(html).toContain('data-organize-options-empty="true"');
  });

  it("hostile state: the engine's refusal renders inline with its copy; the dialog stays open", () => {
    const html = renderToString(
      createElement(OrganizeTagDialog, {
        state: stateWith({ errorCode: "entry_not_found" }),
        tags: TAGS,
        membershipOf: () => NONE,
        onToggle: NOOP,
        onNewDraft: NOOP,
        onSubmitNew: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-organize-error="entry_not_found"');
    expect(html).toContain(COPY.errors.entry_not_found);
    expect(html).toContain('data-organize-dialog="tag"');
  });

  it("a blank new-name has nothing to submit", () => {
    const html = renderToString(
      createElement(OrganizeTagDialog, {
        state: stateWith({ newDraft: "   " }),
        tags: TAGS,
        membershipOf: () => NONE,
        onToggle: NOOP,
        onNewDraft: NOOP,
        onSubmitNew: NOOP,
        onClose: NOOP,
      }),
    );
    expect(buttonTag(html, 'data-organize-new-submit="tag"')).toContain('disabled=""');
  });

  it("the tag manager lists every tag with rename / delete entries naming it", () => {
    const html = renderToString(
      createElement(OrganizeManageTagsDialog, {
        tags: TAGS,
        onRename: NOOP,
        onDelete: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(COPY.manage_tags.title);
    expect(html).toContain(COPY.tag_rename.replace("{{name}}", "trips"));
    expect(html).toContain(COPY.tag_delete.replace("{{name}}", "guides"));
  });
});

describe("the name prompt", () => {
  function renderPrompt(
    dialog:
      | { type: "create-group" }
      | { type: "rename"; kind: "tag" | "group"; id: number; name: string },
    overrides: Partial<LibraryOrganizeState> = {},
  ) {
    return renderToString(
      createElement(OrganizeNameDialog, {
        dialog,
        state: { ...initialOrganizeState(), dialog, ...overrides },
        onDraft: NOOP,
        onSubmit: NOOP,
        onClose: NOOP,
      }),
    );
  }

  it("titles itself by what it asks for and opens a rename on the current name", () => {
    const rename = renderPrompt(
      { type: "rename", kind: "tag", id: 1, name: "trips" },
      { draft: "trips" },
    );
    expect(rename).toContain(COPY.name_dialog.tag_title);
    expect(rename).toContain('value="trips"');
    expect(
      renderPrompt({ type: "rename", kind: "group", id: 7, name: "g" }, { draft: "g" }),
    ).toContain(COPY.name_dialog.group_title);
    expect(renderPrompt({ type: "create-group" })).toContain(COPY.name_dialog.create_group_title);
  });

  it("hostile state: a duplicate name is refused by the engine and the copy renders inline", () => {
    const html = renderPrompt(
      { type: "create-group" },
      { draft: "travel", errorCode: "name_taken" },
    );
    expect(html).toContain('data-organize-error="name_taken"');
    expect(html).toContain(COPY.errors.name_taken.replace("{{kind}}", COPY.group_noun));
    // The prompt stays usable: the draft and the submit survive.
    expect(html).toContain('value="travel"');
    expect(isDisabled(buttonTag(html, 'data-organize-name-submit="true"'))).toBe(false);
  });

  it("a blank name has nothing to submit", () => {
    const html = renderPrompt({ type: "create-group" }, { draft: "" });
    expect(buttonTag(html, 'data-organize-name-submit="true"')).toContain('disabled=""');
  });
});

describe("the delete confirmation (IA-05)", () => {
  it("names the affected scope and what is kept, with cancel focused", () => {
    const html = renderToString(
      createElement(OrganizeDeleteDialog, {
        dialog: { type: "delete", kind: "group", id: 7, name: "travel", count: 5 },
        state: initialOrganizeState(),
        onConfirm: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(COPY.delete_dialog.group_title);
    expect(html).toContain(
      COPY.delete_dialog.group_description.replace("{{name}}", "travel").replace("{{count}}", "5"),
    );
    expect(buttonTag(html, 'data-organize-delete-cancel="true"')).toContain("autofocus");
    expect(html).toContain('data-organize-delete-confirm="true"');
  });

  it("an empty group reads its own scope copy", () => {
    const html = renderToString(
      createElement(OrganizeDeleteDialog, {
        dialog: { type: "delete", kind: "group", id: 8, name: "empty group", count: 0 },
        state: initialOrganizeState(),
        onConfirm: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(
      COPY.delete_dialog.group_description_zero.replace("{{name}}", "empty group"),
    );
  });

  it("the tag variant states the works and files are kept", () => {
    const html = renderToString(
      createElement(OrganizeDeleteDialog, {
        dialog: { type: "delete", kind: "tag", id: 1, name: "trips", count: 3 },
        state: initialOrganizeState(),
        onConfirm: NOOP,
        onClose: NOOP,
      }),
    );
    expect(html).toContain(COPY.delete_dialog.tag_title);
    expect(html).toContain(
      COPY.delete_dialog.tag_description.replace("{{name}}", "trips").replace("{{count}}", "3"),
    );
  });
});
